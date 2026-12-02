//! Child-liveness state mapping and interruption handling for pidfd polling.

use std::io;

const MAX_INTERRUPTED_POLL_RETRIES: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ApplicationChildState {
    Live,
    Exited,
    Unknown,
}

/// Retry an interrupted zero-timeout pidfd poll a bounded number of times.
/// Exhaustion is returned as an error so the caller maps the state to Unknown
/// and proceeds through its existing fail-closed cleanup/reap path.
pub(super) fn poll_fd_is_quiet_with(
    mut poll_once: impl FnMut() -> io::Result<bool>,
) -> io::Result<bool> {
    let mut interrupted_retries = 0;
    loop {
        match poll_once() {
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted
                    && interrupted_retries < MAX_INTERRUPTED_POLL_RETRIES =>
            {
                interrupted_retries += 1;
            }
            result => return result,
        }
    }
}

pub(super) fn application_child_state_from_poll(result: io::Result<bool>) -> ApplicationChildState {
    match result {
        Ok(true) => ApplicationChildState::Live,
        Ok(false) => ApplicationChildState::Exited,
        Err(_) => ApplicationChildState::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_poll_retries_and_other_errors_remain_unknown() {
        let mut attempts = 0;
        let state = application_child_state_from_poll(poll_fd_is_quiet_with(|| {
            attempts += 1;
            if attempts == 1 {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(true)
            }
        }));
        assert_eq!(state, ApplicationChildState::Live);
        assert_eq!(attempts, 2);

        assert_eq!(
            application_child_state_from_poll(Ok(false)),
            ApplicationChildState::Exited
        );
        assert_eq!(
            application_child_state_from_poll(Err(io::Error::other("poll failed"))),
            ApplicationChildState::Unknown
        );
    }

    #[test]
    fn repeated_interrupted_poll_is_bounded_and_remains_unknown() {
        let mut attempts = 0;
        let state = application_child_state_from_poll(poll_fd_is_quiet_with(|| {
            attempts += 1;
            Err(io::Error::from(io::ErrorKind::Interrupted))
        }));
        assert_eq!(
            attempts,
            MAX_INTERRUPTED_POLL_RETRIES + 1,
            "retry budget permits at most eight retries"
        );
        assert_eq!(state, ApplicationChildState::Unknown);
    }
}
