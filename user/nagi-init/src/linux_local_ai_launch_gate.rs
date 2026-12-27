//! Draft sequencing contract for a future PID 1 local AI adapter.

use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LaunchTicket {
    session: NonZeroU64,
    attempt: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Admission {
    Disabled,
    Occupied,
    Stale,
    Exhausted,
}

enum Slot<Child> {
    Empty,
    Starting {
        ticket: LaunchTicket,
        revoked: bool,
    },
    Child {
        session: NonZeroU64,
        child: Child,
        revoked: bool,
    },
}

struct LaunchGate<Child> {
    enabled: bool,
    last_attempt: u64,
    slot: Slot<Child>,
}

impl<Child> Default for LaunchGate<Child> {
    fn default() -> Self {
        Self {
            enabled: false,
            last_attempt: 0,
            slot: Slot::Empty,
        }
    }
}

impl<Child: Eq> LaunchGate<Child> {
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
    fn child_started(&mut self, receipt: LaunchTicket, child: Child) -> Result<bool, Admission> {
        let Slot::Starting { ticket, revoked } = self.slot else {
            return Err(Admission::Stale);
        };
        if ticket != receipt {
            return Err(Admission::Stale);
        }
        self.slot = Slot::Child {
            session: ticket.session,
            child,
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
    fn may_publish(&self, session: NonZeroU64, child: &Child) -> bool {
        matches!(&self.slot, Slot::Child { session: owner, child: bound, revoked: false }
            if *owner == session && bound == child)
    }

    /// Called only after the owning C3 lifecycle consumes a matching reap.
    fn child_reaped(&mut self, child: &Child) -> bool {
        if !matches!(&self.slot, Slot::Child { child: bound, .. } if bound == child) {
            return false;
        }
        self.slot = Slot::Empty;
        true
    }
}

/// C3's long-lived slot owns the admitted lease and the transport.
/// Session-scoped callers borrow this slot and cannot drop its reservation.
/// Trusted C1/C3 adapters supply admission and terminal receipts.
pub(super) struct LaunchOwner<Resources, Child> {
    gate: LaunchGate<Child>,
    resources: Option<Resources>,
    channel: Option<UnixStream>,
}

impl<Resources, Child> Default for LaunchOwner<Resources, Child> {
    fn default() -> Self {
        Self {
            gate: LaunchGate::default(),
            resources: None,
            channel: None,
        }
    }
}

impl<Resources, Child: Eq> LaunchOwner<Resources, Child> {
    pub(super) fn enabled_for_draft() -> Self {
        Self {
            gate: LaunchGate::enabled_for_draft(),
            resources: None,
            channel: None,
        }
    }

    pub(super) fn reserve(
        &mut self,
        session: NonZeroU64,
        resources: Resources,
    ) -> Result<LaunchTicket, Admission> {
        let ticket = self.gate.reserve(session)?;
        self.resources = Some(resources);
        Ok(ticket)
    }

    /// A rejected or late channel is closed before the caller stops its child.
    pub(super) fn child_started(
        &mut self,
        receipt: LaunchTicket,
        child: Child,
        channel: UnixStream,
    ) -> Result<bool, Admission> {
        let published = self.gate.child_started(receipt, child);
        if published == Ok(true) {
            self.channel = Some(channel);
        } else {
            let _ = channel.shutdown(Shutdown::Both);
        }
        published
    }

    /// Call only inside the existing C1 live effect. The callback may perform
    /// bounded delivery and must not wait for engine output.
    fn with_channel<R>(
        &self,
        session: NonZeroU64,
        child: &Child,
        deliver: impl FnOnce(&UnixStream) -> R,
    ) -> Option<R> {
        if !self.gate.may_publish(session, child) {
            return None;
        }
        self.channel.as_ref().map(deliver)
    }

    fn session(&mut self, session: NonZeroU64) -> LaunchSession<'_, Resources, Child> {
        LaunchSession {
            owner: self,
            session,
        }
    }

    pub(super) fn revoke(&mut self, session: NonZeroU64) {
        self.gate.revoke(session);
        if matches!(self.gate.slot, Slot::Child { session: owner, revoked: true, .. }
            if owner == session)
        {
            self.close_channel();
        }
    }

    pub(super) fn no_child_created(&mut self, receipt: LaunchTicket) -> bool {
        if !self.gate.no_child_created(receipt) {
            return false;
        }
        self.resources.take();
        true
    }

    pub(super) fn child_reaped(&mut self, child: &Child) -> bool {
        if !self.gate.child_reaped(child) {
            return false;
        }
        self.close_channel();
        self.resources.take();
        true
    }
}

impl<Resources, Child> LaunchOwner<Resources, Child> {
    fn close_channel(&mut self) {
        if let Some(channel) = self.channel.take() {
            let _ = channel.shutdown(Shutdown::Both);
        }
    }
}

impl<Resources, Child> Drop for LaunchOwner<Resources, Child> {
    fn drop(&mut self) {
        self.close_channel();
        // Losing the C3 slot without a terminal receipt is unrecoverable.
        // Quarantine the outstanding lease for the process lifetime instead
        // of making a possibly live child's resources available again.
        if let Some(resources) = self.resources.take() {
            std::mem::forget(resources);
        }
    }
}

struct LaunchSession<'owner, Resources, Child: Eq> {
    owner: &'owner mut LaunchOwner<Resources, Child>,
    session: NonZeroU64,
}

impl<Resources, Child: Eq> LaunchSession<'_, Resources, Child> {
    fn with_channel<R>(&self, child: &Child, deliver: impl FnOnce(&UnixStream) -> R) -> Option<R> {
        self.owner.with_channel(self.session, child, deliver)
    }
}

impl<Resources, Child: Eq> Drop for LaunchSession<'_, Resources, Child> {
    fn drop(&mut self) {
        self.owner.revoke(self.session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU64;

    fn generation(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).unwrap()
    }

    struct Reservation(std::rc::Rc<std::cell::Cell<usize>>);

    impl Drop for Reservation {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn revocation_shuts_down_the_real_channel_but_holds_reservation_until_exact_reap() {
        use std::io::{Read as _, Write as _};

        let releases = std::rc::Rc::new(std::cell::Cell::new(0));
        let session = generation(1);
        let child = generation(2);
        let unrelated = generation(3);
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut owner = LaunchOwner::enabled_for_draft();
        let ticket = owner
            .reserve(session, Reservation(releases.clone()))
            .unwrap();
        assert_eq!(owner.child_started(ticket, child, stream), Ok(true));
        let mut clone = owner
            .with_channel(session, &child, |channel| channel.try_clone().unwrap())
            .unwrap();
        clone.write_all(b"x").unwrap();
        let mut one = [0];
        peer.read_exact(&mut one).unwrap();
        assert_eq!(one, *b"x");

        owner.revoke(session);
        assert!(owner.with_channel(session, &child, |_| ()).is_none());
        assert_eq!(peer.read(&mut one).unwrap(), 0);
        assert!(clone.write_all(b"y").is_err());
        assert!(!owner.child_reaped(&unrelated));
        assert_eq!(releases.get(), 0);
        assert!(owner.child_reaped(&child));
        assert_eq!(releases.get(), 1);
        assert!(!owner.child_reaped(&child));
    }

    #[test]
    fn revoked_start_closes_its_late_channel_and_retains_resources() {
        use std::io::Read as _;

        let releases = std::rc::Rc::new(std::cell::Cell::new(0));
        let session = generation(1);
        let child = generation(2);
        let (stream, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut owner = LaunchOwner::enabled_for_draft();
        let ticket = owner
            .reserve(session, Reservation(releases.clone()))
            .unwrap();
        owner.revoke(session);
        assert_eq!(owner.child_started(ticket, child, stream), Ok(false));
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_eq!(releases.get(), 0);
        assert!(!owner.no_child_created(ticket));
        assert!(owner.child_reaped(&child));
        assert_eq!(releases.get(), 1);
    }

    #[test]
    fn dropping_the_session_keeps_the_c3_lease_until_matching_terminal_receipts() {
        use std::io::Read as _;

        let releases = std::rc::Rc::new(std::cell::Cell::new(0));
        let session = generation(1);
        let child = generation(2);
        let mut owner = LaunchOwner::enabled_for_draft();

        let pending = owner
            .reserve(session, Reservation(releases.clone()))
            .unwrap();
        drop(owner.session(session));
        assert_eq!(releases.get(), 0);
        assert!(owner.no_child_created(pending));

        let active = owner
            .reserve(session, Reservation(releases.clone()))
            .unwrap();
        let (transport, mut peer) = UnixStream::pair().unwrap();
        assert_eq!(owner.child_started(active, child, transport), Ok(true));
        {
            let session = owner.session(session);
            assert_eq!(session.with_channel(&child, |_| ()), Some(()));
        }
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_eq!(releases.get(), 1);
        assert!(!owner.no_child_created(active));
        assert!(!owner.child_reaped(&generation(3)));
        assert_eq!(releases.get(), 1);
        assert!(owner.child_reaped(&child));
        assert_eq!(releases.get(), 2);
    }

    #[test]
    fn dropping_the_c3_owner_with_an_unconfirmed_attempt_fails_closed() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static RELEASED: AtomicUsize = AtomicUsize::new(0);
        struct PendingLease;
        impl Drop for PendingLease {
            fn drop(&mut self) {
                RELEASED.fetch_add(1, Ordering::Relaxed);
            }
        }

        let mut owner = LaunchOwner::<_, NonZeroU64>::enabled_for_draft();
        owner.reserve(generation(1), PendingLease).unwrap();
        drop(owner);
        assert_eq!(RELEASED.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn stale_no_child_receipt_cannot_drop_a_newer_reservation() {
        let releases = std::rc::Rc::new(std::cell::Cell::new(0));
        let session = generation(1);
        let mut owner = LaunchOwner::<_, NonZeroU64>::enabled_for_draft();
        let old = owner
            .reserve(session, Reservation(releases.clone()))
            .unwrap();
        assert!(owner.no_child_created(old));
        let new = owner
            .reserve(session, Reservation(releases.clone()))
            .unwrap();
        assert!(!owner.no_child_created(old));
        assert_eq!(releases.get(), 1);
        assert!(owner.no_child_created(new));
        assert_eq!(releases.get(), 2);
    }

    #[test]
    fn default_gate_rejects_before_accepting_a_session() {
        let mut gate = LaunchGate::<NonZeroU64>::default();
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
        assert!(!gate.may_publish(session, &old));
        assert!(!gate.child_reaped(&unrelated));
        assert_eq!(gate.reserve(session), Err(Admission::Occupied));
        assert!(gate.child_reaped(&old));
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
        assert!(gate.may_publish(session, &child));
        gate.revoke(session);
        assert!(!gate.may_publish(session, &child));
        assert!(gate.child_reaped(&child));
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
