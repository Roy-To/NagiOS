//! Fail-closed gate for closing the initial login screen.
//!
//! Kept independent of the Linux process owner so the exact cancellation gate
//! and its delayed-child regression can run in the supported host test target.

use std::time::Instant;

#[derive(Debug)]
pub(super) struct VerifiedLoginCancellation(());

impl VerifiedLoginCancellation {
    pub(super) fn from_input_close<E>(
        require_unattached: impl FnOnce() -> Result<(), E>,
        active_children: impl FnOnce() -> usize,
        unresolved_cleanup: impl FnOnce() -> Result<bool, E>,
        unresolved_denial: E,
    ) -> Result<Self, E> {
        // Credential entry precedes child startup. A prior attempt may return
        // here only after exact reap and lease retirement.
        require_unattached()?;
        if active_children() != 0 || unresolved_cleanup()? {
            return Err(unresolved_denial);
        }
        Ok(Self(()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LoginCleanupPoll {
    Complete,
    Pending,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LoginCleanupWait {
    Complete,
    DeadlineExpired,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LoginInputAction {
    RetryRejected,
    RetryExpired,
    Return,
}

pub(super) fn login_input_action<E>(
    error: &E,
    is_confirmed_rejection: impl FnOnce(&E) -> bool,
    is_explicit_deadline: impl FnOnce(&E) -> bool,
) -> LoginInputAction {
    if is_confirmed_rejection(error) {
        LoginInputAction::RetryRejected
    } else if is_explicit_deadline(error) {
        LoginInputAction::RetryExpired
    } else {
        LoginInputAction::Return
    }
}

pub(super) fn classify_login_denial_after_cleanup<E>(
    error: E,
    cleanup_confirmed: bool,
    is_retryable_denial: impl FnOnce(&E) -> bool,
    unresolved_denial: E,
    unknown_denial: E,
) -> E {
    if cleanup_confirmed {
        return error;
    }
    if is_retryable_denial(&error) {
        unresolved_denial
    } else {
        unknown_denial
    }
}

pub(super) fn wait_for_login_cleanup_until(
    deadline: Instant,
    mut poll_cleanup: impl FnMut() -> LoginCleanupPoll,
    mut wait_for_event: impl FnMut(std::time::Duration),
) -> LoginCleanupWait {
    loop {
        match poll_cleanup() {
            LoginCleanupPoll::Complete => return LoginCleanupWait::Complete,
            LoginCleanupPoll::Unknown => return LoginCleanupWait::Unknown,
            LoginCleanupPoll::Pending => {
                let now = Instant::now();
                if now >= deadline {
                    return LoginCleanupWait::DeadlineExpired;
                }
                wait_for_event(deadline.saturating_duration_since(now));
            }
        }
    }
}

/// The foreground grace period limits the fast wait, not ownership of the
/// isolated child. Keep polling Pending with the same owner until retirement.
pub(super) fn wait_for_release_child_cleanup(
    poll_cleanup: impl FnMut() -> LoginCleanupPoll,
) -> LoginCleanupWait {
    wait_for_release_child_cleanup_with_pending_clear(poll_cleanup, || true)
}

/// While the same child remains Pending, periodically retry the host's
/// display-clear operation. Returning true confirms that clear and suppresses
/// further clear attempts; it never completes or weakens child cleanup.
pub(super) fn wait_for_release_child_cleanup_with_pending_clear(
    poll_cleanup: impl FnMut() -> LoginCleanupPoll,
    retry_pending_clear: impl FnMut() -> bool,
) -> LoginCleanupWait {
    use std::time::Duration;

    let interval = Duration::from_millis(10);
    wait_for_release_child_cleanup_with_pending_clear_and(
        Instant::now() + Duration::from_secs(3),
        poll_cleanup,
        |remaining| std::thread::park_timeout(remaining.min(interval)),
        || std::thread::park_timeout(interval),
        retry_pending_clear,
    )
}

fn wait_for_release_child_cleanup_with(
    deadline: Instant,
    poll_cleanup: impl FnMut() -> LoginCleanupPoll,
    wait_before_deadline: impl FnMut(std::time::Duration),
    wait_after_deadline: impl FnMut(),
) -> LoginCleanupWait {
    wait_for_release_child_cleanup_with_pending_clear_and(
        deadline,
        poll_cleanup,
        wait_before_deadline,
        wait_after_deadline,
        || true,
    )
}

fn wait_for_release_child_cleanup_with_pending_clear_and(
    deadline: Instant,
    mut poll_cleanup: impl FnMut() -> LoginCleanupPoll,
    mut wait_before_deadline: impl FnMut(std::time::Duration),
    mut wait_after_deadline: impl FnMut(),
    mut retry_pending_clear: impl FnMut() -> bool,
) -> LoginCleanupWait {
    let mut clear_confirmed = false;
    let mut poll_with_pending_clear = || {
        let outcome = poll_cleanup();
        if outcome == LoginCleanupPoll::Pending && !clear_confirmed {
            clear_confirmed = retry_pending_clear();
        }
        outcome
    };
    let first = wait_for_login_cleanup_until(
        deadline,
        &mut poll_with_pending_clear,
        &mut wait_before_deadline,
    );
    if first != LoginCleanupWait::DeadlineExpired {
        return first;
    }
    loop {
        wait_after_deadline();
        match poll_with_pending_clear() {
            LoginCleanupPoll::Complete => return LoginCleanupWait::Complete,
            LoginCleanupPoll::Unknown => return LoginCleanupWait::Unknown,
            LoginCleanupPoll::Pending => {}
        }
    }
}

/// Pollers can consume an exit notification during nested Desktop work.
pub(super) struct ReleaseLoginChildLiveness(bool);

impl ReleaseLoginChildLiveness {
    pub(super) fn new() -> Self {
        Self(true)
    }

    pub(super) fn observe(&mut self, check: impl FnOnce() -> bool) -> bool {
        self.0 = self.0 && check();
        self.0
    }

    pub(super) fn publish_if_live<E>(
        &mut self,
        check: impl FnOnce() -> bool,
        denied: E,
        publish: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        if !self.observe(check) {
            return Err(denied);
        }
        publish()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        classify_login_denial_after_cleanup, login_input_action, wait_for_login_cleanup_until,
        wait_for_release_child_cleanup, wait_for_release_child_cleanup_with,
        wait_for_release_child_cleanup_with_pending_clear_and, LoginCleanupPoll, LoginCleanupWait,
        LoginInputAction, ReleaseLoginChildLiveness, VerifiedLoginCancellation,
    };
    use std::cell::Cell;
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[derive(Debug, Eq, PartialEq)]
    enum TestDenial {
        AccountRejected,
        UnresolvedSpawnCleanup,
        RequestDeadlineExpired,
        RequestOutcomeUnknown,
        Unavailable,
    }

    #[test]
    fn release_login_child_loss_remains_visible_after_the_exit_was_consumed() {
        let mut live = ReleaseLoginChildLiveness::new();
        assert!(live.observe(|| true));
        assert!(!live.observe(|| false));
        assert!(!live.observe(|| panic!("the empty reaper must not restore liveness")));
    }

    #[test]
    fn release_ready_is_not_published_when_login_exits_during_the_handshake() {
        let mut live = ReleaseLoginChildLiveness::new();
        assert!(live.observe(|| true));
        assert_eq!(
            live.publish_if_live(
                || false,
                TestDenial::Unavailable,
                || { panic!("READY must not be published after Login exit") }
            ),
            Err(TestDenial::Unavailable)
        );
        assert!(!live.observe(|| panic!("Desktop must not restore Login liveness")));
    }

    #[test]
    fn release_cleanup_repolls_pending_retirement() {
        let mut passes = 0;
        let outcome = wait_for_release_child_cleanup(|| {
            passes += 1;
            if passes == 1 {
                LoginCleanupPoll::Pending
            } else {
                LoginCleanupPoll::Complete
            }
        });
        assert_eq!(outcome, LoginCleanupWait::Complete);
        assert_eq!(passes, 2);
    }

    #[test]
    fn explicit_close_requires_no_session_or_unretired_child() {
        use TestDenial::*;

        assert!(VerifiedLoginCancellation::from_input_close(
            || Ok(()),
            || 0,
            || Ok(false),
            UnresolvedSpawnCleanup,
        )
        .is_ok());
        assert_eq!(
            VerifiedLoginCancellation::from_input_close(
                || Ok(()),
                || 1,
                || Ok(false),
                UnresolvedSpawnCleanup,
            )
            .unwrap_err(),
            UnresolvedSpawnCleanup
        );
        assert_eq!(
            VerifiedLoginCancellation::from_input_close(
                || Ok(()),
                || 0,
                || Ok(true),
                UnresolvedSpawnCleanup,
            )
            .unwrap_err(),
            UnresolvedSpawnCleanup
        );
        assert_eq!(
            VerifiedLoginCancellation::from_input_close(
                || Ok(()),
                || 0,
                || Err(Unavailable),
                UnresolvedSpawnCleanup,
            )
            .unwrap_err(),
            Unavailable
        );
        assert_eq!(
            VerifiedLoginCancellation::from_input_close(
                || Err(Unavailable),
                || 0,
                || Ok(false),
                UnresolvedSpawnCleanup,
            )
            .unwrap_err(),
            Unavailable
        );
        assert_eq!(
            classify_login_denial_after_cleanup(
                Unavailable,
                false,
                |denial| matches!(denial, TestDenial::AccountRejected),
                UnresolvedSpawnCleanup,
                TestDenial::RequestOutcomeUnknown,
            ),
            TestDenial::RequestOutcomeUnknown
        );
        let expired = TestDenial::RequestDeadlineExpired;
        assert_eq!(
            login_input_action(
                &expired,
                |denial| matches!(denial, TestDenial::AccountRejected),
                |denial| matches!(denial, TestDenial::RequestDeadlineExpired),
            ),
            LoginInputAction::RetryExpired
        );
    }

    #[test]
    fn rejected_login_waits_for_delayed_child_exit_before_escape_closes() {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("printf 'ready\\n'; read -r token; exec /bin/sleep 0.25")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn delayed cleanup child");
        let child_stdin = child.stdin.take().expect("child stdin");
        let mut child_stdout = std::io::BufReader::new(child.stdout.take().expect("child stdout"));
        let mut child_reaped = false;
        let mut ready = String::new();
        child_stdout
            .read_line(&mut ready)
            .expect("child ready marker");
        assert_eq!(ready, "ready\n");
        assert!(child.try_wait().unwrap().is_none());

        // An authentication rejection is not retryable until the delayed
        // child and its owned cleanup finish, so Escape cannot close yet.
        let denial_before_cleanup = classify_login_denial_after_cleanup(
            TestDenial::AccountRejected,
            false,
            |denial| matches!(denial, TestDenial::AccountRejected),
            TestDenial::UnresolvedSpawnCleanup,
            TestDenial::RequestOutcomeUnknown,
        );
        assert_eq!(denial_before_cleanup, TestDenial::UnresolvedSpawnCleanup);
        assert_eq!(
            login_input_action(
                &denial_before_cleanup,
                |denial| matches!(denial, TestDenial::AccountRejected),
                |denial| matches!(denial, TestDenial::RequestDeadlineExpired),
            ),
            LoginInputAction::Return
        );
        assert_eq!(
            VerifiedLoginCancellation::from_input_close(
                || Ok(()),
                || usize::from(!child_reaped),
                || Ok(!child_reaped),
                TestDenial::UnresolvedSpawnCleanup,
            )
            .unwrap_err(),
            TestDenial::UnresolvedSpawnCleanup
        );

        // Closing the test control pipe represents the cleanup request. The
        // child stays alive briefly, as a just-signalled child can in PID 1.
        drop(child_stdin);
        assert!(child.try_wait().unwrap().is_none());
        let mut pending_polls = 0;
        let cleanup = wait_for_login_cleanup_until(
            Instant::now() + Duration::from_secs(1),
            || match child.try_wait() {
                Ok(Some(_)) => {
                    child_reaped = true;
                    LoginCleanupPoll::Complete
                }
                Ok(None) => {
                    pending_polls += 1;
                    LoginCleanupPoll::Pending
                }
                Err(_) => LoginCleanupPoll::Unknown,
            },
            |remaining| std::thread::sleep(remaining.min(Duration::from_millis(1))),
        );
        assert_eq!(cleanup, LoginCleanupWait::Complete);
        assert!(
            pending_polls > 0,
            "cleanup must observe the delayed child alive"
        );
        let retry_denial = classify_login_denial_after_cleanup(
            TestDenial::AccountRejected,
            true,
            |denial| matches!(denial, TestDenial::AccountRejected),
            TestDenial::UnresolvedSpawnCleanup,
            TestDenial::RequestOutcomeUnknown,
        );
        assert_eq!(retry_denial, TestDenial::AccountRejected);
        let retry_action = login_input_action(
            &retry_denial,
            |denial| matches!(denial, TestDenial::AccountRejected),
            |denial| matches!(denial, TestDenial::RequestDeadlineExpired),
        );
        assert_eq!(
            retry_action,
            LoginInputAction::RetryRejected,
            "confirmed rejection must return to a second input wait"
        );
        let input_waits = 1 + usize::from(retry_action == LoginInputAction::RetryRejected);
        assert_eq!(input_waits, 2);

        // The retry enters another input wait. Escape then follows the ordinary
        // cancellation path once exact child cleanup is confirmed.
        let cancelled = VerifiedLoginCancellation::from_input_close(
            || Ok(()),
            || usize::from(!child_reaped),
            || Ok(!child_reaped),
            TestDenial::UnresolvedSpawnCleanup,
        );
        assert!(cancelled.is_ok());
    }

    #[test]
    fn release_recovery_keeps_polling_the_same_owner_after_the_grace_period() {
        let mut observations = [
            LoginCleanupPoll::Pending,
            LoginCleanupPoll::Pending,
            LoginCleanupPoll::Complete,
        ]
        .into_iter();
        let mut late_waits = 0;
        let result = wait_for_release_child_cleanup_with(
            Instant::now(),
            || observations.next().expect("same owner must remain tracked"),
            |_| panic!("grace already elapsed"),
            || late_waits += 1,
        );
        assert_eq!(result, LoginCleanupWait::Complete);
        assert_eq!(late_waits, 2);
        assert_eq!(observations.next(), None);
    }

    #[test]
    fn pending_clear_retries_until_confirmed_without_finishing_child_cleanup() {
        let mut observations = [
            LoginCleanupPoll::Pending,
            LoginCleanupPoll::Pending,
            LoginCleanupPoll::Pending,
            LoginCleanupPoll::Complete,
        ]
        .into_iter();
        let mut clear_attempts = 0;
        let waits = Cell::new(0);
        let result = wait_for_release_child_cleanup_with_pending_clear_and(
            Instant::now() + Duration::from_secs(1),
            || observations.next().expect("exact child remains tracked"),
            |_| waits.set(waits.get() + 1),
            || waits.set(waits.get() + 1),
            || {
                clear_attempts += 1;
                clear_attempts == 2
            },
        );
        assert_eq!(result, LoginCleanupWait::Complete);
        assert_eq!(clear_attempts, 2, "retry stops only after confirmed clear");
        assert_eq!(
            waits.get(),
            3,
            "child cleanup keeps polling after display clear"
        );
        assert_eq!(observations.next(), None);
    }

    #[test]
    fn completed_retirement_is_observed_at_and_after_deadline() {
        assert_eq!(
            wait_for_login_cleanup_until(Instant::now(), || LoginCleanupPoll::Complete, |_| {}),
            LoginCleanupWait::Complete
        );
        let deadline = Instant::now() + Duration::from_millis(1);
        assert_eq!(
            wait_for_login_cleanup_until(
                deadline,
                || {
                    while Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                    LoginCleanupPoll::Complete
                },
                |_| panic!("a complete poll must not be followed by a wait"),
            ),
            LoginCleanupWait::Complete
        );
    }

    #[test]
    fn unknown_or_expired_pending_login_cleanup_stays_fail_closed() {
        assert_eq!(
            wait_for_login_cleanup_until(
                Instant::now(),
                || LoginCleanupPoll::Unknown,
                |_| panic!("unknown ownership must not be polled again"),
            ),
            LoginCleanupWait::Unknown
        );
        assert_eq!(
            wait_for_login_cleanup_until(
                Instant::now(),
                || LoginCleanupPoll::Pending,
                |_| panic!("bounded pending poll must stop at its deadline"),
            ),
            LoginCleanupWait::DeadlineExpired
        );
    }
}
