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
        };
        Line {
            service,
            catalog_generation,
            launch_generation,
            event,
        }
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
    fn events_keep_the_same_identity_fields() {
        for (state, label) in [
            (Observation::Starting, "starting"),
            (Observation::Ready, "ready"),
            (Observation::Stopped, "stopped"),
            (Observation::Crashed, "crashed"),
            (Observation::Quarantined, "quarantined"),
        ] {
            assert_eq!(state.line("nagi.identity", 2, 3).to_string(),
                format!("nagi-init: service-lifecycle service=nagi.identity catalog_generation=2 launch_generation=3 event={label}"));
        }
    }
}
