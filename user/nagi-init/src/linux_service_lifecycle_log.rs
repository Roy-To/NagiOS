//! Common diagnostic labels for trusted Linux service lifecycle observations.
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Observation {
    Starting,
    Ready,
    Stopped,
    Crashed,
    ExitUnknown,
    Quarantined,
    Retired,
    RetirementUnresolved,
}

impl Observation {
    pub(super) fn from_exit(code: Option<i32>, signal: Option<i32>) -> Self {
        match (code, signal) {
            (Some(0), None) => Self::Stopped,
            (Some(_), None) | (None, Some(_)) => Self::Crashed,
            _ => Self::ExitUnknown,
        }
    }

    pub(super) fn line(
        self,
        service: &str,
        catalog_generation: u64,
        launch_generation: u64,
    ) -> impl fmt::Display + '_ {
        let event = match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Stopped => "stopped",
            Self::Crashed => "crashed",
            Self::ExitUnknown => "exit_unknown",
            Self::Quarantined => "quarantined",
            Self::Retired => "retired",
            Self::RetirementUnresolved => "retirement_unresolved",
        };
        Line {
            service,
            catalog_generation,
            launch_generation,
            event,
        }
    }
}

/// Written before every attempt to launch a desktop app, even one that fails.
pub(super) fn app_start_line(launch: u64) -> impl fmt::Display {
    AppLine {
        launch,
        event: "start",
    }
}

/// How one desktop app launch ended. PID 1 ends an app with SIGKILL itself, so
/// that signal alone does not say that the app failed. The line names no app.
pub(super) fn app_exit_line(
    launch: u64,
    code: Option<i32>,
    signal: Option<i32>,
) -> impl fmt::Display {
    const SIGKILL: i32 = 9;
    let event = match (code, signal) {
        (None, Some(SIGKILL)) => "exit=killed",
        _ => match Observation::from_exit(code, signal) {
            Observation::Stopped => "exit=stopped",
            Observation::Crashed => "exit=crashed",
            _ => "exit=exit_unknown",
        },
    };
    AppLine { launch, event }
}

struct AppLine {
    launch: u64,
    event: &'static str,
}

impl fmt::Display for AppLine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "nagi-init: release app launch={} {}",
            self.launch, self.event
        )
    }
}

/// A boot owner may attempt one admitted reservation, even if launch fails.
#[derive(Default)]
pub(super) struct BootLaunchReservation {
    attempted: bool,
}

impl BootLaunchReservation {
    pub(super) fn try_reserve(&mut self) -> bool {
        !std::mem::replace(&mut self.attempted, true)
    }
}

struct Line<'a> {
    service: &'a str,
    catalog_generation: u64,
    launch_generation: u64,
    event: &'static str,
}

impl fmt::Display for Line<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "nagi-init: service-lifecycle service={} catalog_generation={} launch_generation={} event={}",
            self.service, self.catalog_generation, self.launch_generation, self.event)
    }
}

#[cfg(test)]
mod tests {
    use super::Observation;

    #[test]
    fn exact_exit_is_distinguished_from_an_unknown_result() {
        assert_eq!(Observation::from_exit(Some(0), None), Observation::Stopped);
        assert_eq!(Observation::from_exit(Some(2), None), Observation::Crashed);
        assert_eq!(Observation::from_exit(None, Some(9)), Observation::Crashed);
        assert_eq!(Observation::from_exit(None, None), Observation::ExitUnknown);
        assert_eq!(
            Observation::from_exit(Some(0), Some(9)),
            Observation::ExitUnknown
        );
    }

    #[test]
    fn an_app_ended_by_pid1_is_not_called_a_crash() {
        assert_eq!(
            super::app_start_line(7).to_string(),
            "nagi-init: release app launch=7 start"
        );
        for (code, signal, label) in [
            (Some(0), None, "stopped"),
            (Some(127), None, "crashed"),
            (None, Some(6), "crashed"),
            (None, Some(11), "crashed"),
            (None, Some(9), "killed"),
            (None, None, "exit_unknown"),
        ] {
            assert_eq!(
                super::app_exit_line(7, code, signal).to_string(),
                format!("nagi-init: release app launch=7 exit={label}")
            );
        }
    }

    #[test]
    fn events_keep_the_same_identity_fields() {
        for (state, label) in [
            (Observation::Starting, "starting"),
            (Observation::Ready, "ready"),
            (Observation::Stopped, "stopped"),
            (Observation::Retired, "retired"),
            (Observation::Crashed, "crashed"),
            (Observation::Quarantined, "quarantined"),
        ] {
            assert_eq!(state.line("nagi.identity", 2, 3).to_string(),
                format!("nagi-init: service-lifecycle service=nagi.identity catalog_generation=2 launch_generation=3 event={label}"));
        }
    }
}

#[cfg(test)]
mod reservation_tests {
    use super::{BootLaunchReservation, Observation};

    #[test]
    fn failed_launch_attempt_still_consumes_the_boot_reservation() {
        let mut reservation = BootLaunchReservation::default();
        assert!(reservation.try_reserve());
        // The process may fail before readiness or after an exact reap. The
        // owner keeps its reservation state in either case.
        assert!(!reservation.try_reserve());
        assert!(!reservation.try_reserve());
        assert!(BootLaunchReservation::default().try_reserve());
    }

    #[test]
    fn unresolved_retirement_does_not_claim_quarantine() {
        assert_eq!(
            Observation::RetirementUnresolved
                .line("nagi.identity", 1, 1).to_string(),
            "nagi-init: service-lifecycle service=nagi.identity catalog_generation=1 launch_generation=1 event=retirement_unresolved"
        );
    }
}
