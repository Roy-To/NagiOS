//! Count-only, credential-free diagnostics for the registration display path.

use std::ffi::CStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;
use std::time::{Duration, Instant};

const COUNTER_LIFETIME: Duration = Duration::from_secs(20);
const SETTLE: Duration = Duration::from_millis(500);
const READ_FORMAT_TOTAL_TIMES: u64 = 3; // TIME_ENABLED | TIME_RUNNING
const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 1 << 3;

// Linux x86-64 perf_event_attr v1 prefix, including kprobe_func and probe_offset.
#[repr(C)]
struct PerfAttr {
    event_type: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    kprobe_func: u64,
    probe_offset: u64,
}
const _: () = assert!(std::mem::size_of::<PerfAttr>() == 72);

fn read_count(data: [u8; 24]) -> Option<u64> {
    let [count, enabled, running] =
        std::array::from_fn(|i| u64::from_ne_bytes(data[i * 8..(i + 1) * 8].try_into().unwrap()));
    (enabled > 0 && enabled == running).then_some(count)
}

fn count_delta(current: Option<u64>, baseline: Option<u64>) -> Option<u64> {
    current?.checked_sub(baseline?)
}

struct Counter {
    cpu_fds: Vec<File>,
}

impl Counter {
    fn open(event_type: u32, cpus: i32, symbol: &'static CStr) -> Option<Self> {
        let config = PerfAttr {
            event_type,
            size: std::mem::size_of::<PerfAttr>() as u32,
            config: 0,
            sample_period: 0,
            sample_type: 0,
            read_format: READ_FORMAT_TOTAL_TIMES,
            flags: 0,
            wakeup_events: 0,
            bp_type: 0,
            kprobe_func: symbol.as_ptr() as u64,
            probe_offset: 0,
        };
        let mut cpu_fds = Vec::new();
        for cpu in 0..cpus {
            // System-wide for this CPU so deferred DRM worker callbacks count.
            // The kernel copies config and the fixed NUL-terminated symbol during
            // the call. This opens a local count-only PMU event with no samples.
            let fd = unsafe {
                libc::syscall(
                    libc::SYS_perf_event_open,
                    &config as *const PerfAttr,
                    -1i32,
                    cpu,
                    -1i32,
                    PERF_FLAG_FD_CLOEXEC,
                )
            };
            if fd < 0 {
                return None;
            }
            // A successful perf_event_open returns a newly owned descriptor.
            cpu_fds.push(unsafe { File::from_raw_fd(fd as i32) });
        }
        Some(Self { cpu_fds })
    }

    fn read(&self) -> Option<u64> {
        self.cpu_fds.iter().try_fold(0u64, |total, mut fd| {
            let mut data = [0; 24];
            if fd.read(&mut data).ok()? != data.len() {
                return None;
            }
            total.checked_add(read_count(data)?)
        })
    }
}

pub(super) struct RegistrationDrmObservation {
    counters: [Option<Counter>; 3],
    baseline: [Option<u64>; 3],
    cpus: i32,
    expires: Instant,
    settled: Option<Instant>,
}

impl RegistrationDrmObservation {
    pub(super) fn start() -> Self {
        let expires = Instant::now() + COUNTER_LIFETIME;
        // The reference machine exposes precisely four online vCPUs. If the
        // actual topology differs, record unavailable instead of a partial count.
        let cpus = online_cpus();
        let event_type = std::fs::read_to_string("/sys/bus/event_source/devices/kprobe/type")
            .ok()
            .and_then(|value| value.trim().parse().ok());
        let counters = [
            c"drm_fbdev_shmem_helper_fb_dirty",
            c"drm_fb_helper_pan_display",
            c"bochs_primary_plane_helper_atomic_update",
        ]
        .map(|symbol| {
            event_type
                .filter(|_| cpus == 4)
                .and_then(|kind| Counter::open(kind, cpus, symbol))
        });
        let baseline = counters
            .each_ref()
            .map(|counter| counter.as_ref().and_then(Counter::read));
        Self {
            counters,
            baseline,
            cpus,
            expires,
            settled: None,
        }
    }

    pub(super) fn report(&self, stage: u8) {
        self.report_stage(stage);
    }

    pub(super) fn report_label(&self, stage: &'static str) {
        self.report_stage(stage);
    }

    fn report_stage(&self, stage: impl std::fmt::Display) {
        let counts = std::array::from_fn::<_, 3, _>(|i| {
            if online_cpus() != self.cpus {
                return None;
            }
            count_delta(
                self.counters[i].as_ref().and_then(Counter::read),
                self.baseline[i],
            )
        });
        let [dirty, pan, update] = counts;
        let available = u8::from(dirty.is_some())
            | (u8::from(pan.is_some()) << 1)
            | (u8::from(update.is_some()) << 2);
        super::super::log_pid1_stderr(format_args!(
            "NAGI_LINUX_OWNER_DRM stage={stage} cpu_count={} available_mask={available} dirty={} pan={} bochs_update={}",
            self.cpus, dirty.unwrap_or(0), pan.unwrap_or(0), update.unwrap_or(0)
        ));
    }

    pub(super) fn confirmed(&mut self) {
        self.settled = Some(Instant::now() + SETTLE);
    }

    /// Keep the ordinary input poll schedule. Report once if it naturally
    /// reaches the settling window without the registration loop consuming
    /// its next input. The caller drops this observer before handling that input.
    pub(super) fn poll(&self) -> bool {
        let now = Instant::now();
        if now >= self.expires {
            return true;
        }
        if self.settled.is_some_and(|settled| now >= settled) {
            self.report(4);
            return true;
        }
        false
    }
}

fn online_cpus() -> i32 {
    // sysconf has no side effects. Convert failure and very large counts to 0.
    let cpus = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    i32::try_from(cpus)
        .ok()
        .filter(|cpus| *cpus > 0)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{count_delta, read_count};

    #[test]
    fn registration_drm_counters_reject_partial_and_backward_samples() {
        fn bytes(count: u64, enabled: u64, running: u64) -> [u8; 24] {
            let mut value = [0; 24];
            for (chunk, item) in value.chunks_exact_mut(8).zip([count, enabled, running]) {
                chunk.copy_from_slice(&item.to_ne_bytes());
            }
            value
        }
        assert_eq!(read_count(bytes(0, 3, 3)), Some(0));
        assert_eq!(read_count(bytes(3, 0, 0)), None);
        assert_eq!(read_count(bytes(3, 2, 1)), None);
        assert_eq!(count_delta(Some(8), Some(3)), Some(5));
        assert_eq!(count_delta(Some(2), Some(3)), None);
        assert_eq!(count_delta(None, Some(3)), None);
    }
}
