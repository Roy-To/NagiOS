//! Append one journal record completely, or leave the journal as it was.
//!
//! A record cut short by a full Data volume cannot be read back, and an
//! unreadable journal stops every later start (#1119). The caller holds the
//! journal lock, so nothing else changes the file between these steps.

use std::fs::File;
use std::io::{self, Write};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AppendError {
    /// There was no room for the record, and no byte of it was written.
    RejectedBeforeWrite,
    /// Writing or syncing started and did not finish. Even when the original
    /// length was restored, this start must not assume an outcome.
    Unknown,
}

pub(super) trait AppendTarget: Write {
    fn length(&self) -> io::Result<u64>;
    /// Allocate `[offset, offset + length)` without changing the file length.
    fn reserve(&mut self, offset: u64, length: u64) -> io::Result<()>;
    fn truncate(&mut self, length: u64) -> io::Result<()>;
    fn sync(&mut self) -> io::Result<()>;
}

impl AppendTarget for File {
    fn length(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    #[cfg(target_os = "linux")]
    fn reserve(&mut self, offset: u64, length: u64) -> io::Result<()> {
        #[cfg(test)]
        faults::next_reserve()?;
        Ok(rustix::io::retry_on_intr(|| {
            rustix::fs::fallocate(
                &*self,
                rustix::fs::FallocateFlags::KEEP_SIZE,
                offset,
                length,
            )
        })?)
    }

    #[cfg(not(target_os = "linux"))]
    fn reserve(&mut self, _offset: u64, _length: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn truncate(&mut self, length: u64) -> io::Result<()> {
        self.set_len(length)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

pub(super) fn append_all_or_nothing(
    file: &mut impl AppendTarget,
    record: &[u8],
) -> Result<(), AppendError> {
    let original = file.length().map_err(|_| AppendError::Unknown)?;
    match file.reserve(original, record.len() as u64) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
            ) =>
        {
            return Err(AppendError::RejectedBeforeWrite);
        }
        // The filesystem cannot reserve space. The write below may then run
        // out of it, and restoring the length covers that.
        Err(error) if error.kind() == io::ErrorKind::Unsupported => {}
        Err(_) => return Err(AppendError::Unknown),
    }
    if file.write_all(record).is_err() {
        // Best effort. If this fails too, the next start still finds a record
        // it cannot read and stops, as before.
        let _ = file.truncate(original).and_then(|()| file.sync());
        return Err(AppendError::Unknown);
    }
    file.sync().map_err(|_| AppendError::Unknown)
}

/// Make the nth reservation from now on this thread report a full volume.
#[cfg(test)]
pub(super) mod faults {
    use std::cell::Cell;
    use std::io;

    thread_local!(static FULL_AT: Cell<Option<usize>> = const { Cell::new(None) });

    pub(in super::super) fn fill_data_at_reserve(nth: Option<usize>) {
        FULL_AT.set(nth);
    }

    pub(super) fn next_reserve() -> io::Result<()> {
        match FULL_AT.get() {
            Some(0) => Err(io::ErrorKind::StorageFull.into()),
            Some(nth) => {
                FULL_AT.set(Some(nth - 1));
                Ok(())
            }
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Volume {
        bytes: Vec<u8>,
        synced: Vec<u8>,
        reserve_error: Option<io::ErrorKind>,
        room: Option<usize>,
        truncate_fails: bool,
        sync_fails: bool,
        calls: Vec<&'static str>,
    }

    impl Write for Volume {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.calls.push("write");
            let count = self.room.map_or(data.len(), |room| room.min(data.len()));
            if count == 0 {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.room = self.room.map(|room| room - count);
            self.bytes.extend_from_slice(&data[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl AppendTarget for Volume {
        fn length(&self) -> io::Result<u64> {
            Ok(self.bytes.len() as u64)
        }

        fn reserve(&mut self, offset: u64, length: u64) -> io::Result<()> {
            self.calls.push("reserve");
            assert_eq!((offset, length), (3, 5));
            self.reserve_error.map_or(Ok(()), |kind| Err(kind.into()))
        }

        fn truncate(&mut self, length: u64) -> io::Result<()> {
            self.calls.push("truncate");
            if self.truncate_fails {
                return Err(io::ErrorKind::Other.into());
            }
            self.bytes.truncate(length as usize);
            Ok(())
        }

        fn sync(&mut self) -> io::Result<()> {
            self.calls.push("sync");
            if self.sync_fails {
                return Err(io::ErrorKind::Other.into());
            }
            self.synced = self.bytes.clone();
            Ok(())
        }
    }

    fn volume() -> Volume {
        Volume {
            bytes: b"old".to_vec(),
            synced: b"old".to_vec(),
            ..Volume::default()
        }
    }

    #[test]
    fn a_full_volume_rejects_the_record_before_any_byte_is_written() {
        for kind in [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded] {
            let mut file = Volume {
                reserve_error: Some(kind),
                ..volume()
            };
            assert_eq!(
                append_all_or_nothing(&mut file, b"fresh"),
                Err(AppendError::RejectedBeforeWrite)
            );
            assert_eq!(file.bytes, b"old");
            assert_eq!(file.calls, ["reserve"]);
        }
    }

    #[test]
    fn a_write_cut_short_restores_and_syncs_the_original_length() {
        for room in 0..5 {
            // Also without reservation support, where a full volume first
            // shows up in the write itself.
            for reserve_error in [None, Some(io::ErrorKind::Unsupported)] {
                let mut file = Volume {
                    room: Some(room),
                    reserve_error,
                    ..volume()
                };
                assert_eq!(
                    append_all_or_nothing(&mut file, b"fresh"),
                    Err(AppendError::Unknown)
                );
                assert_eq!(file.synced, b"old");
                assert_eq!(file.bytes, b"old");
                assert_eq!(file.calls[file.calls.len() - 2..], ["truncate", "sync"]);
            }
        }
    }

    #[test]
    fn an_unfinished_append_is_never_reported_as_rejected_or_written() {
        let cases = [
            Volume {
                room: Some(2),
                truncate_fails: true,
                ..volume()
            },
            Volume {
                sync_fails: true,
                ..volume()
            },
            Volume {
                reserve_error: Some(io::ErrorKind::PermissionDenied),
                ..volume()
            },
        ];
        for mut file in cases {
            assert_eq!(
                append_all_or_nothing(&mut file, b"fresh"),
                Err(AppendError::Unknown)
            );
        }
    }

    #[test]
    fn a_complete_record_is_reserved_written_and_synced_once() {
        let mut file = volume();
        assert_eq!(append_all_or_nothing(&mut file, b"fresh"), Ok(()));
        assert_eq!(file.synced, b"oldfresh");
        assert_eq!(file.calls, ["reserve", "write", "sync"]);
    }
}
