//! C1 lease binding for one in-flight local AI request.

use std::sync::Arc;

use crate::{ResolutionError, SessionLeaseRevalidationHandle};

/// Retains the exact trusted Desktop lease from request admission through
/// reply delivery. The broker still owns request correlation, the child
/// identity, and transport. This binding carries no AI grant.
#[must_use]
pub struct LocalAiRequestSession {
    session: Arc<SessionLeaseRevalidationHandle>,
}

impl LocalAiRequestSession {
    /// Check the originating Session and run the broker's bounded admission
    /// effect. Keep model loading, engine waits, and child reap outside it.
    pub fn accept<R>(
        session: &Arc<SessionLeaseRevalidationHandle>,
        admit: impl FnOnce() -> R,
    ) -> Result<(Self, R), ResolutionError> {
        session.with_live_session_effect(|| {
            let result = admit();
            (
                Self {
                    session: Arc::clone(session),
                },
                result,
            )
        })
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
