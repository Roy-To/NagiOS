//! Desktop owns one set of Home search decisions for each live Session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use nagi_home_owner_channel::SearchTarget;

#[derive(Default)]
pub(in super::super) struct SearchConsent {
    files: AtomicBool,
    notes: AtomicBool,
    /// Held while one search reply is checked and written.
    delivery: Mutex<()>,
}

impl SearchConsent {
    pub(in super::super) fn allows(&self, target: SearchTarget) -> bool {
        self.decision(target).load(Ordering::Acquire)
    }

    pub(in super::super) fn set(&self, target: SearchTarget, allow: bool) {
        self.decision(target).store(allow, Ordering::Release);
    }

    /// The broker holds this from its last look at the consent until the reply
    /// is written, so that a refusal never falls between the two. Do not wait
    /// for Desktop while holding it.
    pub(super) fn delivery(&self) -> MutexGuard<'_, ()> {
        self.delivery.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The user's refusal holds from here on, whether or not `save` succeeds.
    /// A reply that had already passed its last check is finished first; each
    /// later one finds the consent gone. The broker's answer deadline bounds
    /// that wait.
    #[cfg_attr(
        not(all(feature = "linux-notes-app", feature = "linux-files-app")),
        allow(dead_code)
    )]
    pub(in super::super) fn refuse(
        &self,
        target: SearchTarget,
        save: impl FnOnce() -> bool,
    ) -> bool {
        self.set(target, false);
        drop(self.delivery());
        save()
    }

    /// The old broker must stop publishing before the new decision takes
    /// effect. A failed retirement leaves the current decision in place.
    pub(in super::super) fn change_after_retirement<E>(
        &self,
        target: SearchTarget,
        allow: bool,
        retire: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        retire()?;
        self.set(target, allow);
        Ok(())
    }

    fn decision(&self, target: SearchTarget) -> &AtomicBool {
        match target {
            SearchTarget::Files => &self.files,
            SearchTarget::Notes => &self.notes,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc::channel;
    use std::thread;

    #[test]
    fn a_refusal_waits_for_a_checked_reply_and_stops_the_next_one() {
        let consent = SearchConsent::default();
        let target = SearchTarget::Files;
        consent.set(target, true);
        let written = AtomicBool::new(false);
        let (checked, was_checked) = channel();
        thread::scope(|scope| {
            let (consent, written) = (&consent, &written);
            scope.spawn(move || {
                let _delivery = consent.delivery();
                assert!(consent.allows(target));
                checked.send(()).unwrap();
                // The refusal is made while this reply is being written.
                while consent.allows(target) {
                    thread::yield_now();
                }
                thread::sleep(std::time::Duration::from_millis(50));
                written.store(true, Ordering::Release);
            });
            was_checked.recv().unwrap();
            assert!(!consent.refuse(target, || {
                assert!(written.load(Ordering::Acquire));
                let _delivery = consent.delivery();
                assert!(!consent.allows(target));
                false
            }));
        });
        assert!(!consent.allows(target));
    }

    /// CI selects Home owner tests by name, so a selected one runs this too.
    pub(in super::super) fn check_refusal_order() {
        a_refusal_waits_for_a_checked_reply_and_stops_the_next_one();
    }

    #[test]
    fn an_in_flight_home_reply_finishes_before_the_permission_changes() {
        let consent = SearchConsent::default();
        let target = SearchTarget::Notes;
        consent.set(target, true);
        consent.set(SearchTarget::Files, true);

        let (mut home, mut owner) = UnixStream::pair().unwrap();
        let (reply_started, started) = channel();
        let (release_reply, released) = channel();
        let (retirement_started, retiring) = channel();
        thread::scope(|scope| {
            let consent = &consent;
            let broker = scope.spawn(move || {
                reply_started.send(()).unwrap();
                released.recv().unwrap();
                assert!(consent.allows(target));
                owner.write_all(b"notes search reply").unwrap();
            });
            started.recv().unwrap();
            let desktop = scope.spawn(move || {
                consent.change_after_retirement(target, false, || {
                    retirement_started.send(()).unwrap();
                    broker.join().map_err(|_| ())?;
                    let mut response = Vec::new();
                    home.read_to_end(&mut response).map_err(|_| ())?;
                    assert_eq!(response, b"notes search reply");
                    Ok::<(), ()>(())
                })
            });
            retiring.recv().unwrap();
            assert!(consent.allows(target));
            release_reply.send(()).unwrap();
            desktop.join().unwrap().unwrap();
        });

        assert!(!consent.allows(target));
        assert!(consent.allows(SearchTarget::Files));
        assert_eq!(
            consent.change_after_retirement(target, true, || Err(())),
            Err(())
        );
        assert!(!consent.allows(target));
    }
}
