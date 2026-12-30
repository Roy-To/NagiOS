//! State transitions for one request at a time. A caller shared between tasks
//! serializes these short operations and performs writes after releasing it.

use crate::{Failure, Terminal, MAX_ANSWER_BYTES};
use std::time::{Duration, Instant};

const STOP_LIMIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Accepted,
    Busy,
    Stale,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Cancelled(u64),
    Revoked(u64),
    WorkDeadline(u64),
    SendDeadline(u64),
    StopDeadline(u64),
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Running {
        id: u64,
        deadline: Instant,
    },
    Approved {
        id: u64,
        deadline: Instant,
        reply: Terminal,
    },
    Sending {
        id: u64,
        deadline: Instant,
    },
    Stopping {
        id: u64,
        deadline: Instant,
    },
    Closed,
}

impl State {
    fn id(&self) -> Option<u64> {
        match self {
            Self::Running { id, .. }
            | Self::Approved { id, .. }
            | Self::Sending { id, .. }
            | Self::Stopping { id, .. } => Some(*id),
            Self::Idle | Self::Closed => None,
        }
    }
}

#[derive(Default)]
pub struct Lifecycle {
    last_id: u64,
    state: State,
}

impl Lifecycle {
    /// IDs increase for the lifetime of this connection and carry no authority.
    pub fn start(&mut self, id: u64, deadline: Instant) -> Admission {
        if matches!(self.state, State::Closed) {
            return Admission::Closed;
        }
        if id <= self.last_id {
            return Admission::Stale;
        }
        self.last_id = id;
        if !matches!(self.state, State::Idle) {
            return Admission::Busy;
        }
        self.state = State::Running { id, deadline };
        Admission::Accepted
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.state, State::Closed)
    }

    pub fn stage_allowed(&self, id: u64, now: Instant) -> bool {
        matches!(self.state, State::Running { id: active, deadline } if active == id && now < deadline)
    }

    /// Call only once the engine has completed the request and released its work.
    pub fn approve(&mut self, id: u64, reply: Terminal, now: Instant) -> bool {
        let State::Running {
            id: active,
            deadline,
        } = self.state
        else {
            return false;
        };
        if active != id || now >= deadline {
            return false;
        }
        let reply = match reply {
            Terminal::Answer(text) | Terminal::MeasuredAnswer { text, .. }
                if text.len() > MAX_ANSWER_BYTES =>
            {
                Terminal::Failed(Failure::OutputTooLarge)
            }
            reply => reply,
        };
        self.state = State::Approved {
            id,
            deadline,
            reply,
        };
        true
    }

    /// Claims the only terminal write. The send budget includes any permitted
    /// grace period. The work deadline no longer applies once sending starts.
    pub fn begin_write(
        &mut self,
        id: u64,
        now: Instant,
        send_budget: Duration,
    ) -> Option<Terminal> {
        let State::Approved {
            id: active,
            deadline,
            ..
        } = &self.state
        else {
            return None;
        };
        if *active != id || now >= *deadline || send_budget.is_zero() {
            return None;
        }
        let send_deadline = now.checked_add(send_budget)?;
        let approved = std::mem::replace(
            &mut self.state,
            State::Sending {
                id,
                deadline: send_deadline,
            },
        );
        match approved {
            State::Approved { reply, .. } => Some(reply),
            _ => unreachable!("the approved state was just checked"),
        }
    }

    /// A false return discards the completion. A failed or late write also
    /// closes the connection to prevent reuse of an ambiguous byte stream.
    pub fn finish_write(&mut self, id: u64, now: Instant, delivered: bool) -> bool {
        let State::Sending {
            id: active,
            deadline,
        } = self.state
        else {
            return false;
        };
        if active != id {
            return false;
        }
        let accepted = delivered && now < deadline;
        self.state = if accepted { State::Idle } else { State::Closed };
        accepted
    }

    pub fn cancel(&mut self, id: u64, now: Instant) -> Option<Stop> {
        if self.state.id() != Some(id) {
            return None;
        }
        match self.state {
            State::Running { .. } => self.begin_stop(id, now),
            State::Approved { .. } => self.state = State::Idle,
            State::Sending { .. } => self.state = State::Closed,
            State::Stopping { .. } | State::Closed | State::Idle => return None,
        }
        Some(Stop::Cancelled(id))
    }

    fn begin_stop(&mut self, id: u64, now: Instant) {
        self.state = match now.checked_add(STOP_LIMIT) {
            Some(deadline) => State::Stopping { id, deadline },
            None => State::Closed,
        };
    }

    /// The trusted engine owner calls this after verifying that this request
    /// can no longer execute on the engine. A late or unrelated acknowledgement
    /// never permits another request.
    pub fn confirm_stopped(&mut self, id: u64, now: Instant) -> bool {
        let State::Stopping {
            id: active,
            deadline,
        } = self.state
        else {
            return false;
        };
        if active != id || now >= deadline {
            return false;
        }
        self.state = State::Idle;
        true
    }

    /// Revocation is terminal even on an idle channel and takes priority over
    /// both an approved result and an in-progress write.
    pub fn revoke(&mut self) -> Option<Stop> {
        let stopped = self.state.id().map(Stop::Revoked);
        self.state = State::Closed;
        stopped
    }

    pub fn expire(&mut self, now: Instant) -> Option<Stop> {
        match self.state {
            State::Running { id, deadline } if now >= deadline => {
                self.begin_stop(id, now);
                Some(Stop::WorkDeadline(id))
            }
            State::Approved { id, deadline, .. } if now >= deadline => {
                self.state = State::Idle;
                Some(Stop::WorkDeadline(id))
            }
            State::Sending { id, deadline } if now >= deadline => {
                self.state = State::Closed;
                Some(Stop::SendDeadline(id))
            }
            State::Stopping { id, deadline } if now >= deadline => {
                self.state = State::Closed;
                Some(Stop::StopDeadline(id))
            }
            _ => None,
        }
    }
}
