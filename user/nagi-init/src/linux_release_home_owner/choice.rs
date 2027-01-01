//! The app the user chose in Home, shared by the thread that answers Home and
//! the launch thread.
//!
//! The launch thread holds the choice before the answer is written. Home may
//! close its screen as soon as it reads the answer, so a choice handed over
//! afterwards could be lost.
//!
//! The lock is held only to look at the state or to change it, never while
//! checking an app, using the channel or waiting for anything else.

#[cfg(feature = "linux-notes-app")]
use nagi_model::ObjectId;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long an approval can wait for the worker to begin writing.
const BEGIN_LIMIT: Duration = Duration::from_secs(2);
/// Time for the worker to record the result after its socket deadline.
const DELIVERY_GRACE: Duration = Duration::from_millis(100);
/// How long Home may take to exit after the answer was written.
const EXIT_LIMIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in super::super) enum Destination {
    App(String),
    #[cfg(feature = "linux-files-app")]
    FilesItem(super::super::files_owner::HomeSelection),
    #[cfg(feature = "linux-notes-app")]
    Note(ObjectId),
}

/// `App` is the launch thread's own name for an app. The ID that Home sent goes
/// no further than the check.
enum State<App> {
    Idle,
    /// The launch thread has to check this ID.
    Asked {
        number: u64,
        destination: Destination,
    },
    Refused {
        number: u64,
    },
    /// The launch thread holds the choice. Whether Home was told is not known.
    Approved {
        app: App,
        at: Instant,
    },
    /// The worker claimed the approval and is writing without the lock.
    Delivering {
        app: App,
        deadline: Instant,
    },
    /// Home was told.
    Accepted {
        app: App,
        written: Instant,
    },
    /// Nothing will be opened, whatever happens next.
    Dropped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Verdict {
    Waiting,
    Refused,
    /// The answer must be written now.
    Approved,
    /// Write nothing and end.
    Dropped,
}

pub(crate) enum ExitWait {
    Waiting,
    Exited,
    Ended,
}

pub(crate) struct Choice<App> {
    /// The number of the last question, and the state.
    state: Mutex<(u64, State<App>)>,
    changed: Condvar,
}

impl<App: Clone> Choice<App> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new((0, State::Idle)),
            changed: Condvar::new(),
        }
    }

    /// Every change is one assignment, so a panic elsewhere leaves no half state.
    fn lock(&self) -> MutexGuard<'_, (u64, State<App>)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // The thread that answers Home.

    /// Asks the launch thread to check the destination. `None` once a choice was held or
    /// dropped; the caller then ends without an answer.
    pub(crate) fn ask(&self, destination: Destination) -> Option<u64> {
        let mut state = self.lock();
        if !matches!(state.1, State::Idle) {
            return None;
        }
        let number = state.0.checked_add(1)?;
        *state = (
            number,
            State::Asked {
                number,
                destination,
            },
        );
        Some(number)
    }

    /// Waits up to `wait` for the answer to question `number`.
    pub(crate) fn verdict(&self, number: u64, wait: Duration) -> Verdict {
        let state = self.lock();
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, wait, |(_, state)| {
                matches!(state, State::Asked { .. })
            })
            .unwrap_or_else(PoisonError::into_inner);
        Self::settle(&mut state.1, number)
    }

    /// The time for the check is over. An approval that came first stands, so
    /// Home and the launch thread never disagree.
    pub(crate) fn give_up(&self, number: u64) -> Verdict {
        let mut state = self.lock();
        if matches!(&state.1, State::Asked { number: asked, .. } if *asked == number) {
            state.1 = State::Refused { number };
        }
        Self::settle(&mut state.1, number)
    }

    fn settle(state: &mut State<App>, number: u64) -> Verdict {
        match state {
            State::Asked { .. } => Verdict::Waiting,
            State::Refused { number: refused } if *refused == number => {
                *state = State::Idle;
                Verdict::Refused
            }
            State::Approved { .. } => Verdict::Approved,
            _ => Verdict::Dropped,
        }
    }

    /// Claim the approval just before writing. Cancellation that won first
    /// leaves nothing to send.
    pub(crate) fn begin_delivery(&self, now: Instant, answer_limit: Duration) -> bool {
        let mut state = self.lock();
        let State::Approved { app, at } = &state.1 else {
            return false;
        };
        if now >= *at + BEGIN_LIMIT {
            state.1 = State::Dropped;
            return false;
        }
        state.1 = State::Delivering {
            app: app.clone(),
            deadline: now + answer_limit + DELIVERY_GRACE,
        };
        true
    }

    /// `open_accepted` was written completely at `written`. A safety stop
    /// or the last deadline can still make the choice unusable.
    pub(crate) fn answer_written(&self, written: Instant) {
        let mut state = self.lock();
        if let State::Delivering { app, deadline } = &state.1 {
            state.1 = if written < *deadline {
                State::Accepted {
                    app: app.clone(),
                    written,
                }
            } else {
                State::Dropped
            };
        }
    }

    /// Nothing answers Home any more. Only a choice that Home was told about
    /// remains.
    pub(crate) fn answering_ended(&self) {
        let mut state = self.lock();
        if !matches!(state.1, State::Accepted { .. }) {
            state.1 = State::Dropped;
        }
    }

    // The launch thread.

    /// The ID to check now, with the number to answer it by.
    pub(crate) fn question(&self) -> Option<(u64, Destination)> {
        match &self.lock().1 {
            State::Asked {
                number,
                destination,
            } => Some((*number, destination.clone())),
            _ => None,
        }
    }

    /// Answers question `number`. An answer that comes too late, or to another
    /// question, changes nothing.
    pub(crate) fn answer(&self, number: u64, approved: Option<App>, now: Instant) {
        let mut state = self.lock();
        if !matches!(&state.1, State::Asked { number: asked, .. } if *asked == number) {
            return;
        }
        state.1 = match approved {
            Some(app) => State::Approved { app, at: now },
            None => State::Refused { number },
        };
        drop(state);
        self.changed.notify_all();
    }

    fn deadline(state: &State<App>) -> Option<Instant> {
        match state {
            State::Approved { at, .. } => Some(*at + BEGIN_LIMIT),
            State::Delivering { deadline, .. } => Some(*deadline),
            State::Accepted { written, .. } => Some(*written + EXIT_LIMIT),
            _ => None,
        }
    }

    /// Use the deadline of the current phase. In particular, a timeout from
    /// before delivery started cannot drop a delivery already in progress.
    pub(crate) fn observe_exit(&self, looked_at: Instant, exited: bool) -> ExitWait {
        let mut state = self.lock();
        if exited && matches!(state.1, State::Accepted { .. }) {
            return ExitWait::Exited;
        }
        if Self::deadline(&state.1).is_some_and(|limit| looked_at < limit) {
            return ExitWait::Waiting;
        }
        state.1 = State::Dropped;
        ExitWait::Ended
    }

    /// Whether the launch thread holds a choice, so Home gets no more keys.
    pub(crate) fn is_held(&self) -> bool {
        Self::deadline(&self.lock().1).is_some()
    }

    #[cfg(test)]
    pub(crate) fn exit_limit(&self) -> Option<Instant> {
        Self::deadline(&self.lock().1)
    }

    #[cfg(test)]
    pub(crate) fn is_unsettled(&self) -> bool {
        matches!(
            self.lock().1,
            State::Approved { .. } | State::Delivering { .. }
        )
    }

    /// No choice was held, Home did not exit in time, or something it needs ended.
    pub(crate) fn cancel(&self) {
        self.lock().1 = State::Dropped;
        self.changed.notify_all();
    }

    /// The app to open now that Home has ended by itself in time, at most once:
    /// Home was told, and its exit code is 0. `None` stands for a signal.
    pub(crate) fn take(&self, exit_code: Option<i32>) -> Option<App> {
        match std::mem::replace(&mut self.lock().1, State::Dropped) {
            State::Accepted { app, .. } if exit_code == Some(0) => Some(app),
            _ => None,
        }
    }
}
