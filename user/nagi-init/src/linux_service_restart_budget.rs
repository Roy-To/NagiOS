pub(crate) mod restart_budget {
    //! In-memory budget for a single optional service launch chain.

    use std::time::Duration;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub(crate) enum Decision {
        Restart,
        Stop(StopReason),
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub(crate) enum StopReason {
        Count,
        Deadline,
        Clock,
    }

    impl StopReason {
        pub(crate) const fn label(self) -> &'static str {
            match self {
                Self::Count => "restart_count_exhausted",
                Self::Deadline => "restart_deadline_elapsed",
                Self::Clock => "restart_clock_invalid",
            }
        }
    }

    /// Owned by one optional service launch chain. Construct only when the owner
    /// starts a new chain. Readiness and generation changes do not restore it.
    pub(crate) struct RestartBudget {
        started: Duration,
        last: Duration,
        maximum_elapsed: Duration,
        remaining: u8,
        stopped: Option<StopReason>,
    }

    impl RestartBudget {
        pub(crate) fn new(started: Duration, maximum_count: u8, maximum_elapsed: Duration) -> Self {
            Self {
                started,
                last: started,
                maximum_elapsed,
                remaining: maximum_count,
                stopped: None,
            }
        }

        /// Call once after the owner verifies and reaps the current instance.
        /// A returned retry consumes budget even if the subsequent launch fails.
        pub(crate) fn after_crash(&mut self, now: Duration) -> Decision {
            if let Some(reason) = self.stopped {
                return Decision::Stop(reason);
            }
            let reason = if now < self.last {
                StopReason::Clock
            } else if now.saturating_sub(self.started) >= self.maximum_elapsed {
                StopReason::Deadline
            } else if self.remaining == 0 {
                StopReason::Count
            } else {
                self.last = now;
                self.remaining -= 1;
                return Decision::Restart;
            };
            self.stopped = Some(reason);
            Decision::Stop(reason)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        fn seconds(value: u64) -> Duration {
            Duration::from_secs(value)
        }

        #[test]
        fn a_ready_interval_does_not_refill_the_same_chain() {
            let mut budget = RestartBudget::new(seconds(10), 2, seconds(30));
            assert_eq!(budget.after_crash(seconds(11)), Decision::Restart);
            assert_eq!(budget.after_crash(seconds(12)), Decision::Restart);
            assert_eq!(
                budget.after_crash(seconds(13)),
                Decision::Stop(StopReason::Count)
            );
            assert_eq!(
                budget.after_crash(seconds(14)),
                Decision::Stop(StopReason::Count)
            );
        }

        #[test]
        fn the_deadline_is_exclusive_and_latches() {
            let mut budget = RestartBudget::new(seconds(10), 3, seconds(30));
            assert_eq!(budget.after_crash(seconds(39)), Decision::Restart);
            assert_eq!(
                budget.after_crash(seconds(40)),
                Decision::Stop(StopReason::Deadline)
            );
            assert_eq!(
                budget.after_crash(seconds(39)),
                Decision::Stop(StopReason::Deadline)
            );
        }

        #[test]
        fn an_invalid_clock_and_empty_budgets_fail_closed() {
            let mut budget = RestartBudget::new(seconds(10), 5, seconds(30));
            assert_eq!(budget.after_crash(seconds(12)), Decision::Restart);
            assert_eq!(
                budget.after_crash(seconds(11)),
                Decision::Stop(StopReason::Clock)
            );
            assert_eq!(
                RestartBudget::new(seconds(10), 0, seconds(30)).after_crash(seconds(10)),
                Decision::Stop(StopReason::Count)
            );
            assert_eq!(
                RestartBudget::new(seconds(10), 5, Duration::ZERO).after_crash(seconds(10)),
                Decision::Stop(StopReason::Deadline)
            );
        }

        #[test]
        fn stop_reasons_have_distinct_stable_diagnostic_values() {
            assert_eq!(StopReason::Count.label(), "restart_count_exhausted");
            assert_eq!(StopReason::Deadline.label(), "restart_deadline_elapsed");
            assert_eq!(StopReason::Clock.label(), "restart_clock_invalid");
        }
    }
}
