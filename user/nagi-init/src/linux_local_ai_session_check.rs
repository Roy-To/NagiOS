//! Maintenance checks for the development-only Home worker.

use std::thread;
use std::time::Duration;

use nagi_identity_session::{LiveStatus, SessionLeaseRevalidationHandle, TryLiveError};

const SNAPSHOT_RETRIES: usize = 2;
const SNAPSHOT_RETRY_DELAY: Duration = Duration::from_millis(1);

pub(super) fn stopped(
    session: &SessionLeaseRevalidationHandle,
    cancelled: impl Fn() -> bool,
) -> bool {
    stop_after_snapshot(
        || {
            session
                .try_live_snapshot()
                .map(|snapshot| snapshot.status())
        },
        cancelled,
    )
}

fn stop_after_snapshot(
    mut snapshot: impl FnMut() -> Result<LiveStatus, TryLiveError>,
    cancelled: impl Fn() -> bool,
) -> bool {
    // The Home channel and worker share the C1 issuer. Its zero-wait snapshot
    // can see contention while the Session is still live. Resume only after a
    // fresh Live observation. Spawn and reply still require C1 live effects.
    for retry in 0..=SNAPSHOT_RETRIES {
        if cancelled() {
            return true;
        }
        match snapshot() {
            Ok(LiveStatus::Live) => return cancelled(),
            Err(TryLiveError::StateUnavailable) if retry < SNAPSHOT_RETRIES => {
                thread::sleep(SNAPSHOT_RETRY_DELAY);
            }
            _ => return true,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use nagi_identity_session::TryClockError;
    use std::cell::Cell;

    #[test]
    fn one_busy_snapshot_does_not_end_a_still_live_request() {
        let mut samples = [Err(TryLiveError::StateUnavailable), Ok(LiveStatus::Live)].into_iter();
        assert!(!stop_after_snapshot(|| samples.next().unwrap(), || false));
        assert_eq!(samples.next(), None);
    }

    #[test]
    fn a_terminal_snapshot_never_retries() {
        for result in [
            Ok(LiveStatus::Revoked),
            Ok(LiveStatus::Expired),
            Err(TryLiveError::Clock(TryClockError::Unavailable)),
        ] {
            let mut samples = [result].into_iter();
            assert!(stop_after_snapshot(|| samples.next().unwrap(), || false));
            assert_eq!(samples.next(), None);
        }
    }

    #[test]
    fn persistent_unavailability_stops_within_three_samples() {
        let mut samples = [Err(TryLiveError::StateUnavailable); 3].into_iter();
        assert!(stop_after_snapshot(|| samples.next().unwrap(), || false));
        assert_eq!(samples.next(), None);
    }

    #[test]
    fn cancellation_between_samples_prevents_further_probe() {
        let cancelled = Cell::new(false);
        assert!(stop_after_snapshot(
            || {
                assert!(!cancelled.replace(true));
                Err(TryLiveError::StateUnavailable)
            },
            || cancelled.get(),
        ));
    }

    #[test]
    fn revocation_during_contention_does_not_resume_the_worker() {
        let mut samples =
            [Err(TryLiveError::StateUnavailable), Ok(LiveStatus::Revoked)].into_iter();
        assert!(stop_after_snapshot(|| samples.next().unwrap(), || false));
        assert_eq!(samples.next(), None);
    }
}
