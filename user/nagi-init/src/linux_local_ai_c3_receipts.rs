//! Local AI adapter for the existing exact C3 terminal result. This candidate
//! borrows C3's identity proof and never waits on or signals the child itself.

#[path = "linux_local_ai_launch_gate.rs"]
mod gate;

use super::pid1_terminal_result::{ExactProcessTerminalResult, ExactTerminalState};
use gate::{Admission, LaunchOwner, LaunchTicket};
use nagi_init_spawn_contract::{SpawnedProcessIdentity, SpawnedProcessPidfd};
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;

#[derive(Eq, PartialEq)]
struct C3Child<Record> {
    process_instance: SpawnedProcessIdentity,
    record: Record,
}

struct C3LocalAiOwner<Resources, Record> {
    launch: LaunchOwner<Resources, C3Child<Record>>,
}

impl<Resources, Record> Default for C3LocalAiOwner<Resources, Record> {
    fn default() -> Self {
        Self {
            launch: LaunchOwner::default(),
        }
    }
}

impl<Resources, Record: Copy + Eq> C3LocalAiOwner<Resources, Record> {
    fn reserve(
        &mut self,
        session: NonZeroU64,
        resources: Resources,
    ) -> Result<LaunchTicket, Admission> {
        self.launch.reserve(session, resources)
    }

    fn attach_spawn(
        &mut self,
        ticket: LaunchTicket,
        proof: &SpawnedProcessPidfd,
        record: Record,
        channel: UnixStream,
    ) -> Result<bool, Admission> {
        self.launch.child_started(
            ticket,
            C3Child {
                process_instance: proof.identity(),
                record,
            },
            channel,
        )
    }

    fn revoke(&mut self, session: NonZeroU64) {
        self.launch.revoke(session);
    }

    fn confirm_no_child(&mut self, ticket: LaunchTicket) -> bool {
        self.launch.no_child_created(ticket)
    }

    /// ProcessLifecycle is the sole reaper. A status observed before it
    /// finishes retiring the descriptor and supervisor record is insufficient.
    fn consume_terminal(&mut self, result: ExactProcessTerminalResult<Record>) -> bool {
        if !matches!(result.state, ExactTerminalState::Complete(_))
            || result.gate_disposition.is_none()
        {
            return false;
        }
        self.launch.child_reaped(&C3Child {
            process_instance: result.process_instance,
            record: result.record,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::pid1_owned_launch_lease::LaunchGateDisposition;
    use super::super::pid1_terminal_result::TerminalResultLedger;
    use super::super::ServiceExitStatus;
    use super::*;
    use nagi_init_spawn_contract::{test_identity, test_pidfd_for_identity};
    use std::cell::Cell;
    use std::io::Read;
    use std::rc::Rc;

    struct Lease(Rc<Cell<usize>>);
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    const SESSION: NonZeroU64 = NonZeroU64::MIN;
    const RECORD: u64 = 42;
    const EXIT: ServiceExitStatus = ServiceExitStatus {
        exit_code: Some(0),
        signal: None,
    };

    #[test]
    fn revoked_late_start_holds_shared_memory_admission_until_c3_finishes() {
        use nagi_model::{MeasuredMemory, MemoryAdmissionAccount, MemoryMeasurement};

        struct FixedAvailable;
        impl MemoryMeasurement for FixedAvailable {
            fn currently_available_bytes(&self) -> Option<u64> {
                Some(10)
            }
        }

        let memory = MemoryAdmissionAccount::new(FixedAvailable, 2);
        let mut disabled = C3LocalAiOwner::<_, u64>::default();
        assert_eq!(
            disabled.reserve(SESSION, memory.reserve(8).unwrap()),
            Err(Admission::Disabled)
        );
        let mut owner = C3LocalAiOwner {
            launch: LaunchOwner::enabled_for_draft(),
        };
        let ticket = owner.reserve(SESSION, memory.reserve(8).unwrap()).unwrap();
        owner.revoke(SESSION);

        let identity = test_identity(74);
        let proof = test_pidfd_for_identity(identity.clone());
        let (transport, mut peer) = UnixStream::pair().unwrap();
        assert_eq!(
            owner.attach_spawn(ticket, &proof, RECORD, transport),
            Ok(false)
        );
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert!(memory.reserve(1).is_err());
        assert!(!owner.consume_terminal(ExactProcessTerminalResult {
            process_instance: identity.clone(),
            record: RECORD,
            gate_disposition: Some(LaunchGateDisposition::Unknown),
            state: ExactTerminalState::Unknown,
        }));
        assert!(memory.reserve(1).is_err());

        let mut ledger = TerminalResultLedger::default();
        ledger.reserve_completion_slot().unwrap();
        ledger.push_complete(
            identity.clone(),
            RECORD,
            EXIT,
            Some(LaunchGateDisposition::Unknown),
        );
        assert!(owner.consume_terminal(ledger.take_complete(&identity, RECORD).unwrap().unwrap()));
        assert_eq!(
            memory.measured_memory(),
            MeasuredMemory::Available { available_bytes: 8 }
        );
        assert!(memory.reserve(8).is_ok());
    }

    #[test]
    fn only_the_matching_complete_c3_receipt_retires_the_ai_reservation() {
        let releases = Rc::new(Cell::new(0));
        let mut owner = C3LocalAiOwner {
            launch: LaunchOwner::enabled_for_draft(),
        };
        let ticket = owner.reserve(SESSION, Lease(releases.clone())).unwrap();
        let identity = test_identity(73);
        let proof = test_pidfd_for_identity(identity.clone());
        let (transport, mut peer) = UnixStream::pair().unwrap();
        assert_eq!(
            owner.attach_spawn(ticket, &proof, RECORD, transport),
            Ok(true)
        );
        owner.revoke(SESSION);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert!(!owner.confirm_no_child(ticket));

        let mut ledger = TerminalResultLedger::default();
        for (process_instance, record, disposition, state) in [
            (
                identity.clone(),
                RECORD,
                Some(LaunchGateDisposition::Released),
                ExactTerminalState::Reaped(EXIT),
            ),
            (
                test_identity(73),
                RECORD,
                Some(LaunchGateDisposition::Released),
                ExactTerminalState::Complete(EXIT),
            ),
            (
                identity.clone(),
                RECORD + 1,
                Some(LaunchGateDisposition::Released),
                ExactTerminalState::Complete(EXIT),
            ),
            (
                identity.clone(),
                RECORD,
                None,
                ExactTerminalState::Complete(EXIT),
            ),
        ] {
            assert!(!owner.consume_terminal(ExactProcessTerminalResult {
                process_instance,
                record,
                gate_disposition: disposition,
                state,
            }));
            assert_eq!(releases.get(), 0);
        }
        ledger.reserve_completion_slot().unwrap();
        ledger.push_complete(
            identity.clone(),
            RECORD,
            EXIT,
            Some(LaunchGateDisposition::Released),
        );
        let complete = ledger.take_complete(&identity, RECORD).unwrap().unwrap();
        assert!(owner.consume_terminal(complete.clone()));
        assert_eq!(releases.get(), 1);
        assert!(!owner.consume_terminal(complete));
        assert_eq!(releases.get(), 1);
    }
}
