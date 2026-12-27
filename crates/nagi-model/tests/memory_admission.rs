use core::cell::Cell;
use nagi_model::memory_admission::{
    MeasuredMemory, MemoryAdmissionAccount, MemoryAdmissionError, MemoryMeasurement,
};
use std::rc::Rc;

#[derive(Clone)]
struct FakeMeasurement {
    available: Rc<Cell<Option<u64>>>,
}

impl MemoryMeasurement for FakeMeasurement {
    fn currently_available_bytes(&self) -> Option<u64> {
        self.available.get()
    }
}

fn fixture(
    available: Option<u64>,
    foreground_reserve: u64,
) -> (
    MemoryAdmissionAccount<FakeMeasurement>,
    Rc<Cell<Option<u64>>>,
) {
    let value = Rc::new(Cell::new(available));
    let account = MemoryAdmissionAccount::new(
        FakeMeasurement {
            available: value.clone(),
        },
        foreground_reserve,
    );
    (account, value)
}

#[test]
fn exact_memory_is_reserved_and_one_byte_less_is_insufficient() {
    let (account, _) = fixture(Some(1024), 128);

    let reservation = account.reserve(896).unwrap();
    assert_eq!(
        reservation.measured_memory(),
        MeasuredMemory::Available {
            available_bytes: 896
        }
    );
    reservation.commit();

    assert_eq!(
        account.reserve(897).err(),
        Some(MemoryAdmissionError::Insufficient {
            required_bytes: 897,
            available_bytes: 896,
        })
    );
}

#[test]
fn an_unknown_measurement_is_not_zero_or_insufficient() {
    let (account, value) = fixture(None, 20);

    assert_eq!(account.measured_memory(), MeasuredMemory::Unavailable);
    assert_eq!(
        account.reserve(10).err(),
        Some(MemoryAdmissionError::Unavailable)
    );

    value.set(Some(30));
    account.reserve(10).unwrap().commit();
}

#[test]
fn pending_reservations_are_subtracted_once_and_cancel_releases_them() {
    let (account, _) = fixture(Some(1000), 100);

    let first = account.reserve(500).unwrap();
    assert_eq!(
        first.measured_memory(),
        MeasuredMemory::Available {
            available_bytes: 900
        }
    );
    assert_eq!(
        account.reserve(401).err(),
        Some(MemoryAdmissionError::Insufficient {
            required_bytes: 401,
            available_bytes: 400,
        })
    );
    drop(first);
    assert_eq!(
        account.measured_memory(),
        MeasuredMemory::Available {
            available_bytes: 900
        }
    );

    account.reserve(900).unwrap().commit();
}

#[test]
fn current_foreground_use_is_not_subtracted_a_second_time() {
    // The measurement already excludes current foreground use. The account
    // subtracts only the policy reserve supplied by its owner.
    let (account, _) = fixture(Some(1000), 100);
    let reservation = account.reserve(900).unwrap();
    assert_eq!(
        reservation.measured_memory(),
        MeasuredMemory::Available {
            available_bytes: 900
        }
    );
    reservation.commit();
}

#[test]
fn a_commit_replaces_the_pending_amount_with_the_next_measurement() {
    let (account, value) = fixture(Some(1000), 100);
    let reservation = account.reserve(500).unwrap();
    assert_eq!(
        reservation.measured_memory(),
        MeasuredMemory::Available {
            available_bytes: 900
        }
    );

    // The backend's actual allocation is now included by the OS measurement.
    value.set(Some(500));
    reservation.commit();

    assert_eq!(
        account.measured_memory(),
        MeasuredMemory::Available {
            available_bytes: 400
        }
    );
    account.reserve(400).unwrap().commit();
}

#[test]
fn known_pressure_refuses_and_a_fresh_recovery_measurement_admits() {
    let (account, value) = fixture(Some(120), 100);
    assert_eq!(
        account.reserve(30).err(),
        Some(MemoryAdmissionError::Insufficient {
            required_bytes: 30,
            available_bytes: 20,
        })
    );

    value.set(Some(130));
    account.reserve(30).unwrap().commit();
}
