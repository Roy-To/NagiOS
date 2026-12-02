//! Child-liveness state mapping and interruption handling for pidfd polling.

use std::io;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ApplicationChildState {
    Live,
    Exited,
    Unknown,
}

pub(super) fn poll_fd_is_quiet_with(
    mut poll_once: impl FnMut() -> io::Result<bool>,
) -> io::Result<bool> {
    loop {
        match poll_once() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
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
}
