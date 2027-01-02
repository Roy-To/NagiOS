//! Memory admission for the one local AI worker, and its place in the
//! kernel's out-of-memory order.
//!
//! The kernel is built without MEMCG, so nothing here caps the worker. A
//! request is refused before launch when memory is short or unreadable, and
//! the kernel is asked to prefer the worker if memory runs out later.

use std::fs::OpenOptions;
use std::io::{self, Write};

use nagi_init_spawn_contract::SpawnedProcessPidfd;
use nagi_model::{MemoryAdmissionAccount, MemoryAdmissionError, MemoryMeasurement};

/// The provisional minimum from the Granite test manifest. The product value
/// waits for the reference machine measurement (E-11).
pub(super) const PROVISIONAL_MINIMUM_BYTES: u64 = 3 * 1024 * 1024 * 1024;

/// The highest value: the worker is the first choice, not a guarantee.
const WORKER_OOM_SCORE_ADJ: &[u8] = b"1000";

pub(super) struct GuestMemory;

impl MemoryMeasurement for GuestMemory {
    fn currently_available_bytes(&self) -> Option<u64> {
        parse_available(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
}

/// Hold the reservation for all of `work`, which launches the worker and
/// returns after stopping it. `work` does not run unless memory is admitted.
/// The global worker slot allows one worker, also while a stopped one is
/// still waiting to be reaped.
pub(super) fn with_admission<M: MemoryMeasurement, T>(
    account: &MemoryAdmissionAccount<M>,
    required_bytes: u64,
    work: impl FnOnce() -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let _reservation = account.reserve(required_bytes).map_err(|error| {
        let reason = match error {
            MemoryAdmissionError::Insufficient { .. } => "insufficient",
            MemoryAdmissionError::Unavailable => "unmeasured",
        };
        super::log_pid1_stderr(format_args!(
            "nagi-init: local AI worker not started (memory {reason})"
        ));
        "model_memory"
    })?;
    work()
}

/// Ask the kernel to stop this worker first. Call it only after the worker's
/// exec, when it no longer shares memory with PID 1. A worker that has already
/// exited is left to the exchange, which reports the exit.
pub(super) fn prefer_for_oom(worker: &SpawnedProcessPidfd) -> io::Result<()> {
    // The open file names one process. If the worker is still alive after the
    // open, its number was not reused and the file is the worker's.
    let file = OpenOptions::new()
        .write(true)
        .open(format!("/proc/{}/oom_score_adj", worker.process_id()));
    if has_exited(worker)? {
        return Ok(());
    }
    match file?.write_all(WORKER_OOM_SCORE_ADJ) {
        Err(_) if has_exited(worker)? => Ok(()),
        result => result,
    }
}

fn has_exited(process: &SpawnedProcessPidfd) -> io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: process.as_raw_fd()?,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: poll points to one initialized entry for this call.
        let ready = unsafe { libc::poll(&mut poll, 1, 0) };
        if ready >= 0 {
            return Ok(ready > 0);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Exactly one well-formed `MemAvailable` line, or no measurement.
fn parse_available(meminfo: &str) -> Option<u64> {
    let mut lines = meminfo
        .lines()
        .filter_map(|line| line.strip_prefix("MemAvailable:"));
    let (line, None) = (lines.next()?, lines.next()) else {
        return None;
    };
    let mut fields = line.split_whitespace();
    let (Some(count), Some("kB"), None) = (fields.next(), fields.next(), fields.next()) else {
        return None;
    };
    if !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    count.parse::<u64>().ok()?.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_model::MeasuredMemory;

    struct Sample(Option<u64>);

    impl MemoryMeasurement for Sample {
        fn currently_available_bytes(&self) -> Option<u64> {
            self.0
        }
    }

    #[test]
    fn work_starts_only_with_the_full_minimum_measured() {
        let required = PROVISIONAL_MINIMUM_BYTES;
        for (available, admitted) in [
            (Some(required), true),
            (Some(required - 1), false),
            (Some(0), false),
            (None, false),
        ] {
            let account = MemoryAdmissionAccount::new(Sample(available), 0);
            let mut started = false;
            let result = with_admission(&account, required, || {
                started = true;
                Ok(())
            });
            assert_eq!(started, admitted);
            assert_eq!(
                result,
                if admitted {
                    Ok(())
                } else {
                    Err("model_memory")
                }
            );
        }
    }

    #[test]
    fn the_reservation_lasts_for_the_work_and_is_returned_after_failure() {
        let account = MemoryAdmissionAccount::new(Sample(Some(10)), 2);
        for outcome in [Ok(()), Err("worker_launch")] {
            let result = with_admission(&account, 8, || {
                assert_eq!(
                    account.measured_memory(),
                    MeasuredMemory::Available { available_bytes: 0 }
                );
                outcome
            });
            assert_eq!(result, outcome);
            assert_eq!(
                account.measured_memory(),
                MeasuredMemory::Available { available_bytes: 8 }
            );
        }
    }

    #[test]
    fn a_missing_repeated_or_malformed_measurement_is_not_a_number() {
        assert_eq!(
            parse_available("MemTotal: 9 kB\nMemAvailable:    12 kB\nBuffers: 1 kB\n"),
            Some(12 * 1024)
        );
        for invalid in [
            "",
            "MemTotal: 9 kB\n",
            "MemAvailable: 1 kB\nMemAvailable: 1 kB\n",
            "MemAvailable: 1\n",
            "MemAvailable: 1 MB\n",
            "MemAvailable: 1 kB extra\n",
            "MemAvailable: +1 kB\n",
            "MemAvailable: -1 kB\n",
            "MemAvailable: kB\n",
            "MemAvailable: 18446744073709551615 kB\n",
        ] {
            assert_eq!(parse_available(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn the_running_kernel_reports_available_memory() {
        assert!(GuestMemory
            .currently_available_bytes()
            .is_some_and(|bytes| bytes > 0));
    }

    #[test]
    fn only_a_live_worker_is_preferred_when_memory_runs_out() {
        use nagi_init_spawn_contract::test_pidfd_for_existing_process;
        use std::process::{Command, Stdio};

        let score = |process: &str| {
            std::fs::read_to_string(format!("/proc/{process}/oom_score_adj")).unwrap()
        };
        let before = score("self");
        let mut child = Command::new("sleep")
            .arg("60")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let worker = test_pidfd_for_existing_process(child.id()).unwrap();

        let raised = prefer_for_oom(&worker);
        let after = score(&child.id().to_string());
        child.kill().unwrap();
        child.wait().unwrap();
        raised.unwrap();
        assert_eq!(after.trim(), "1000");
        assert_eq!(score("self"), before);

        // Its number may belong to another process now.
        assert!(has_exited(&worker).unwrap());
        prefer_for_oom(&worker).unwrap();
    }
}
