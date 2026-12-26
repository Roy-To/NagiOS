//! Draft sequencing contract for a future PID 1 local AI adapter.

use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LaunchTicket {
    session: NonZeroU64,
    attempt: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Admission {
    Disabled,
    Occupied,
    Stale,
    Exhausted,
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    Starting {
        ticket: LaunchTicket,
        revoked: bool,
    },
    Child {
        session: NonZeroU64,
        generation: NonZeroU64,
        revoked: bool,
    },
}

#[derive(Default)]
struct LaunchGate {
    enabled: bool,
    last_attempt: u64,
    slot: Slot,
}

impl LaunchGate {
    fn enabled_for_draft() -> Self {
        Self {
            enabled: true,
            ..Self::default()
        }
    }

    /// The caller has already checked C1, the model lease and admission.
    fn reserve(&mut self, session: NonZeroU64) -> Result<LaunchTicket, Admission> {
        if !self.enabled {
            return Err(Admission::Disabled);
        }
        if !matches!(self.slot, Slot::Empty) {
            return Err(Admission::Occupied);
        }
        self.last_attempt = self
            .last_attempt
            .checked_add(1)
            .ok_or(Admission::Exhausted)?;
        let ticket = LaunchTicket {
            session,
            attempt: self.last_attempt,
        };
        self.slot = Slot::Starting {
            ticket,
            revoked: false,
        };
        Ok(ticket)
    }

    /// The C3 adapter supplies the exact verified generation. False means
    /// that the adapter must stop and reap this child without publishing it.
    fn child_started(
        &mut self,
        receipt: LaunchTicket,
        generation: NonZeroU64,
    ) -> Result<bool, Admission> {
        let Slot::Starting { ticket, revoked } = self.slot else {
            return Err(Admission::Stale);
        };
        if ticket != receipt {
            return Err(Admission::Stale);
        }
        self.slot = Slot::Child {
            session: ticket.session,
            generation,
            revoked,
        };
        Ok(!revoked)
    }

    /// Only a trusted C3 receipt proving no child may retire a pending start.
    fn no_child_created(&mut self, receipt: LaunchTicket) -> bool {
        if !matches!(self.slot, Slot::Starting { ticket, .. } if ticket == receipt) {
            return false;
        }
        self.slot = Slot::Empty;
        true
    }

    /// Called before requesting shutdown. The C3 owner retains all handles.
    fn revoke(&mut self, session: NonZeroU64) {
        match &mut self.slot {
            Slot::Starting { ticket, revoked } if ticket.session == session => *revoked = true,
            Slot::Child {
                session: owner,
                revoked,
                ..
            } if *owner == session => *revoked = true,
            _ => {}
        }
    }

    /// Check inside the existing C1 live-effect before delivering a reply.
    fn may_publish(&self, session: NonZeroU64, child: NonZeroU64) -> bool {
        matches!(self.slot, Slot::Child { session: owner, generation, revoked: false }
            if owner == session && generation == child)
    }

    /// Called only after the owning C3 lifecycle consumes a matching reap.
    fn child_reaped(&mut self, child: NonZeroU64) -> bool {
        if !matches!(self.slot, Slot::Child { generation, .. } if generation == child) {
            return false;
        }
        self.slot = Slot::Empty;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU64;

    fn generation(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).unwrap()
    }

    #[test]
    fn default_gate_rejects_before_accepting_a_session() {
        let mut gate = LaunchGate::default();
        assert_eq!(gate.reserve(generation(1)), Err(Admission::Disabled));
    }

    #[test]
    fn revoked_start_does_not_release_the_slot_before_exact_reap() {
        let session = generation(1);
        let old = generation(2);
        let unrelated = generation(3);
        let mut gate = LaunchGate::enabled_for_draft();
        let ticket = gate.reserve(session).unwrap();
        gate.revoke(session);
        assert_eq!(gate.child_started(ticket, old), Ok(false));
        assert!(!gate.may_publish(session, old));
        assert!(!gate.child_reaped(unrelated));
        assert_eq!(gate.reserve(session), Err(Admission::Occupied));
        assert!(gate.child_reaped(old));
        gate.reserve(session).unwrap();
    }

    #[test]
    fn another_session_cannot_revoke_the_live_binding() {
        let session = generation(1);
        let child = generation(2);
        let mut gate = LaunchGate::enabled_for_draft();
        let ticket = gate.reserve(session).unwrap();
        assert_eq!(gate.child_started(ticket, child), Ok(true));
        gate.revoke(generation(3));
        assert!(gate.may_publish(session, child));
        gate.revoke(session);
        assert!(!gate.may_publish(session, child));
        assert!(gate.child_reaped(child));
        gate.reserve(generation(3)).unwrap();
    }

    #[test]
    fn a_confirmed_no_child_releases_only_the_matching_reservation() {
        let session = generation(1);
        let mut gate = LaunchGate::enabled_for_draft();
        let old = gate.reserve(session).unwrap();
        assert!(gate.no_child_created(old));
        let current = gate.reserve(session).unwrap();
        gate.revoke(session);
        assert!(!gate.no_child_created(old));
        assert_eq!(
            gate.child_started(old, generation(2)),
            Err(Admission::Stale)
        );
        assert_eq!(gate.reserve(session), Err(Admission::Occupied));
        assert!(gate.no_child_created(current));
        gate.reserve(session).unwrap();
    }
}
