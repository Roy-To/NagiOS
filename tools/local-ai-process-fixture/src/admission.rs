//! Host only. Product measurement and foreground reservation are OS-owned.

use nagi_local_ai_channel::Failure;
use nagi_model::{
    MemoryAdmissionAccount, MemoryAdmissionError, MemoryMeasurement, MemoryReservation,
};
use std::ffi::OsStr;

pub struct HostMemory;

impl MemoryMeasurement for HostMemory {
    fn currently_available_bytes(&self) -> Option<u64> {
        parse_available(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
}

fn parse_available(status: &str) -> Option<u64> {
    let mut available = status
        .lines()
        .filter_map(|line| line.strip_prefix("MemAvailable:"));
    let line = available.next()?;
    if available.next().is_some() {
        return None;
    }
    let mut fields = line.split_whitespace();
    let count = fields.next()?;
    if !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let kib = count.parse::<u64>().ok()?;
    if fields.next()? != "kB" || fields.next().is_some() {
        return None;
    }
    kib.checked_mul(1024)
}

pub fn reserve<M: MemoryMeasurement>(
    account: &MemoryAdmissionAccount<M>,
    required: u64,
) -> Result<MemoryReservation<'_, M>, Failure> {
    account.reserve(required).map_err(|error| match error {
        MemoryAdmissionError::Unavailable => Failure::MemoryUnavailable,
        MemoryAdmissionError::Insufficient { .. } => Failure::InsufficientMemory,
    })
}

fn supports_optimized(flags: [bool; 6]) -> bool {
    flags.into_iter().all(|present| present)
}

fn avx2_available() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        // The standard runtime detector accounts for OS support for AVX state.
        supports_optimized([
            std::is_x86_feature_detected!("avx"),
            std::is_x86_feature_detected!("avx2"),
            std::is_x86_feature_detected!("bmi2"),
            std::is_x86_feature_detected!("f16c"),
            std::is_x86_feature_detected!("fma"),
            std::is_x86_feature_detected!("sse4.2"),
        ])
    }
    #[cfg(not(target_arch = "x86_64"))]
    supports_optimized([false; 6])
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CpuProfile {
    Baseline,
    Avx2,
}

impl CpuProfile {
    pub fn detected() -> Self {
        if avx2_available() {
            Self::Avx2
        } else {
            Self::Baseline
        }
    }

    pub fn executable<'a>(self, baseline: &'a OsStr, avx2: &'a OsStr) -> &'a OsStr {
        match self {
            Self::Baseline => baseline,
            Self::Avx2 => avx2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Avx2 => "avx2",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_avx2_and_os_feature_is_needed() {
        assert!(supports_optimized([true; 6]));
        for missing in 0..6 {
            let mut features = [true; 6];
            features[missing] = false;
            assert!(!supports_optimized(features));
        }
    }

    #[test]
    fn profile_selects_only_its_corresponding_completion_executable() {
        let baseline = OsStr::new("baseline-completion");
        let avx2 = OsStr::new("avx2-completion");
        assert_eq!(CpuProfile::Baseline.executable(baseline, avx2), baseline);
        assert_eq!(CpuProfile::Avx2.executable(baseline, avx2), avx2);
        assert_eq!(CpuProfile::Baseline.label(), "baseline");
        assert_eq!(CpuProfile::Avx2.label(), "avx2");
        #[cfg(not(target_arch = "x86_64"))]
        assert_eq!(CpuProfile::detected(), CpuProfile::Baseline);
    }

    #[test]
    fn reservation_distinguishes_denial_and_releases_on_idle() {
        struct Sample(Option<u64>);
        impl MemoryMeasurement for Sample {
            fn currently_available_bytes(&self) -> Option<u64> {
                self.0
            }
        }
        let missing = MemoryAdmissionAccount::new(Sample(None), 2);
        assert_eq!(reserve(&missing, 8).err(), Some(Failure::MemoryUnavailable));
        let available = MemoryAdmissionAccount::new(Sample(Some(10)), 2);
        let held = reserve(&available, 8).unwrap();
        assert_eq!(
            reserve(&available, 1).err(),
            Some(Failure::InsufficientMemory)
        );
        drop(held);
        assert!(reserve(&available, 8).is_ok());
    }

    #[test]
    fn conflicting_available_memory_samples_are_unavailable() {
        assert_eq!(
            parse_available("MemAvailable: 1536 kB\nMemAvailable: 4096 kB\n"),
            None
        );
    }

    #[test]
    fn memory_samples_use_the_kernel_unsigned_decimal_representation() {
        for value in ["+4096", "-1", "4_096", "４０９６"] {
            assert_eq!(
                parse_available(&format!("MemAvailable: {value} kB\n")),
                None
            );
        }
        assert_eq!(parse_available("MemAvailable: 0 kB\n"), Some(0));
    }

    #[test]
    fn memory_is_read_from_the_os_available_field_only() {
        assert_eq!(
            parse_available("MemFree: 22 kB\nMemAvailable: 1536 kB\n"),
            Some(1572864)
        );
        assert_eq!(parse_available("MemFree: 2000 kB\n"), None);
        assert_eq!(parse_available("MemAvailable: 1536 MB\n"), None);
        assert_eq!(
            parse_available("MemAvailable: 18446744073709551615 kB\n"),
            None
        );
    }
}
