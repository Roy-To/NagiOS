//! C1 lease binding for one in-flight local AI request.

use std::sync::Arc;

use crate::{ResolutionError, SessionLeaseRevalidationHandle};

/// Separates loss of the originating Session from a live broker refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalAiAdmissionError<E> {
    Session(ResolutionError),
    Broker(E),
}

/// Retains the exact trusted Desktop lease from request admission through
/// reply delivery. The broker still owns request correlation, the child
/// identity, and transport. This binding carries no AI grant.
#[must_use]
pub struct LocalAiRequestSession {
    session: Arc<SessionLeaseRevalidationHandle>,
}

impl LocalAiRequestSession {
    /// Issue a binding only after the broker admits the request under the
    /// originating live Session. Keep model loading, engine waits, and child
    /// reap outside this bounded admission effect.
    pub fn accept<R, E>(
        session: &Arc<SessionLeaseRevalidationHandle>,
        admit: impl FnOnce() -> Result<R, E>,
    ) -> Result<(Self, R), LocalAiAdmissionError<E>> {
        Self::admit_request(session, |binding| admit().map(|value| (binding, value)))
    }

    /// Insert the binding and its request into the same bounded owner queue
    /// operation. Constructing the queue entry afterwards would let logout
    /// race publication. The callback must not wait for space or do I/O.
    pub fn admit_request<R, E>(
        session: &Arc<SessionLeaseRevalidationHandle>,
        enqueue: impl FnOnce(Self) -> Result<R, E>,
    ) -> Result<R, LocalAiAdmissionError<E>> {
        session
            .with_live_session_effect(|| {
                enqueue(Self {
                    session: Arc::clone(session),
                })
            })
            .map_err(LocalAiAdmissionError::Session)?
            .map_err(LocalAiAdmissionError::Broker)
    }

    /// Recheck the originating Desktop after model verification and before
    /// asking C3 to spawn. C3 still owns request cancellation and exact reap
    /// if the session ends after this check.
    pub fn revalidate_before_spawn(
        &self,
        current_session: &Arc<SessionLeaseRevalidationHandle>,
    ) -> Result<(), ResolutionError> {
        self.with_current_session(current_session, || ())
    }

    /// Admit a bounded C3 start request after model verification, within the
    /// same Session effect as the final liveness check. The callback only
    /// commits the start request to the broker. Process launch, blocking I/O,
    /// cancellation and exact reap remain the C3 owner's responsibility.
    pub fn admit_spawn<R, E>(
        &self,
        current_session: &Arc<SessionLeaseRevalidationHandle>,
        enqueue: impl FnOnce() -> Result<R, E>,
    ) -> Result<R, LocalAiAdmissionError<E>> {
        self.with_current_session(current_session, enqueue)
            .map_err(LocalAiAdmissionError::Session)?
            .map_err(LocalAiAdmissionError::Broker)
    }

    /// Deliver a single terminal reply on the retained Desktop lease. The
    /// current handle must come from the trusted reply destination. The broker
    /// checks its request/child match and performs bounded delivery inside
    /// this callback. Discard the reply on any error.
    pub fn deliver<R>(
        self,
        current_session: &Arc<SessionLeaseRevalidationHandle>,
        deliver: impl FnOnce() -> R,
    ) -> Result<R, ResolutionError> {
        self.with_current_session(current_session, deliver)
    }

    fn with_current_session<R>(
        &self,
        current_session: &Arc<SessionLeaseRevalidationHandle>,
        effect: impl FnOnce() -> R,
    ) -> Result<R, ResolutionError> {
        if !Arc::ptr_eq(&self.session, current_session) {
            return Err(ResolutionError::Denied);
        }
        self.session.with_live_session_effect(effect)
    }
}
