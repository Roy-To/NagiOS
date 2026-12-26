//! The app the user chose in Home, shared by the thread that answers Home and
//! the launch thread.
//!
//! The launch thread holds the choice before the answer is written. Home may
//! close its screen as soon as it reads the answer, so a choice handed over
//! afterwards could be lost.
//!
//! The lock is held only to look at the state or to change it, never while
//! checking an app, using the channel or waiting for anything else.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long the launch thread waits to learn whether the answer was written.
const WRITTEN_LIMIT: Duration = Duration::from_secs(2);
/// How long Home may take to exit after the answer was written.
const EXIT_LIMIT: Duration = Duration::from_secs(2);

/// `App` is the launch thread's own name for an app. The ID that Home sent goes
/// no further than the check.
enum State<App> {
    Idle,
    /// The launch thread has to check this ID.
    Asked {
        number: u64,
        id: String,
    },
    Refused {
        number: u64,
    },
    /// The launch thread holds the choice. Whether Home was told is not known.
    Approved {
        app: App,
        at: Instant,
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

/// How the Home process ended.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HomeExit {
    pub(crate) at: Instant,
    /// `None` after a signal.
    pub(crate) exit_code: Option<i32>,
}

pub(crate) struct Choice<App> {
    /// The number of the last question, and the state.
    state: Mutex<(u64, State<App>)>,
    changed: Condvar,
}

impl<App: Copy> Choice<App> {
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

    /// Asks the launch thread to check `id`. `None` once a choice was held or
    /// dropped; the caller then ends without an answer.
    pub(crate) fn ask(&self, id: String) -> Option<u64> {
        let mut state = self.lock();
        if !matches!(state.1, State::Idle) {
            return None;
        }
        let number = state.0.checked_add(1)?;
        *state = (number, State::Asked { number, id });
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

    /// `open_accepted` was written completely at `written`.
    pub(crate) fn answer_written(&self, written: Instant) {
        let mut state = self.lock();
        if let State::Approved { app, .. } = state.1 {
            state.1 = State::Accepted { app, written };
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
    pub(crate) fn question(&self) -> Option<(u64, String)> {
        match &self.lock().1 {
            State::Asked { number, id } => Some((*number, id.clone())),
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

    /// Whether the launch thread leaves Home alone to exit by itself. It asks
    /// on every turn once it holds a choice, and when the screen or the child
    /// ended. `false` drops whatever there was, and the usual cleanup follows.
    pub(crate) fn lets_home_exit(&self, now: Instant) -> bool {
        let mut state = self.lock();
        let until = match state.1 {
            State::Approved { at, .. } => Some(at + WRITTEN_LIMIT),
            State::Accepted { written, .. } => Some(written + EXIT_LIMIT),
            _ => None,
        };
        let waits = until.is_some_and(|until| now < until);
        if !waits {
            state.1 = State::Dropped;
        }
        drop(state);
        self.changed.notify_all();
        waits
    }

    /// Whether the launch thread holds a choice, so Home gets no more keys.
    pub(crate) fn is_held(&self) -> bool {
        matches!(
            self.lock().1,
            State::Approved { .. } | State::Accepted { .. }
        )
    }

    /// Whether it is still open if Home will be told. A child that has already
    /// exited is kept until this is settled.
    pub(crate) fn is_unsettled(&self) -> bool {
        matches!(self.lock().1, State::Approved { .. })
    }

    /// The Session or the login ended, or the cleanup failed.
    pub(crate) fn cancel(&self) {
        self.lock().1 = State::Dropped;
        self.changed.notify_all();
    }

    /// The app to open now that Home has ended, at most once: Home was told, and
    /// ended by itself in time with exit code 0.
    pub(crate) fn take(&self, exit: HomeExit) -> Option<App> {
        let mut state = self.lock();
        let State::Accepted { app, written } = std::mem::replace(&mut state.1, State::Dropped)
        else {
            return None;
        };
        // Home may end before this side has noted that the answer was written.
        let in_time = exit.at.saturating_duration_since(written) <= EXIT_LIMIT;
        (in_time && exit.exit_code == Some(0)).then_some(app)
    }
}
