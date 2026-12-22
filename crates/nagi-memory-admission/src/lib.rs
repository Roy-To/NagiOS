#![no_std]

//! Shared Host contract for measured-memory admission.
//!
//! The Resource Manager owns measurement, pending reservations, and the
//! foreground reserve. The Model Manager consumes the resulting budget and
//! applies its model's manifest minimum. This crate supplies no product
//! measurement backend or foreground-reserve default.

use core::cell::Cell;

/// A memory result after the Resource Manager removes pending reservations
/// and the foreground reserve from a fresh OS measurement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MeasuredMemory {
    Available { available_bytes: u64 },
    Unavailable,
}

/// The resources passed from the Resource Manager to model admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MeasuredResourceBudget {
    pub memory: MeasuredMemory,
    pub available_storage_bytes: u64,
    pub cpu_cores: u8,
    pub gpu_available: bool,
}

/// The distinguishable reasons a measured memory request was not admitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryAdmissionError {
    Insufficient {
        required_bytes: u64,
        available_bytes: u64,
    },
    Unavailable,
}

/// The Resource Manager's trusted current-memory boundary.
///
/// The returned value is the amount the OS can currently allocate. Resident
/// models and current foreground use are already reflected in it. `None` is
/// an unavailable measurement, never zero or sufficient capacity.
pub trait MemoryMeasurement {
    fn currently_available_bytes(&self) -> Option<u64>;
}

/// Tracks only the Resource Manager's unsettled admission amounts.
pub struct MemoryAdmissionAccount<M> {
    measurement: M,
    foreground_reserve_bytes: u64,
    pending_reserved_bytes: Cell<u64>,
}

impl<M: MemoryMeasurement> MemoryAdmissionAccount<M> {
    pub const fn new(measurement: M, foreground_reserve_bytes: u64) -> Self {
        Self {
            measurement,
            foreground_reserve_bytes,
            pending_reserved_bytes: Cell::new(0),
        }
    }

    /// Measures now and removes only unsettled reservations and the configured
    /// foreground reserve. The OS value already contains current resident and
    /// foreground use, so neither is deducted again here.
    pub fn measured_memory(&self) -> MeasuredMemory {
        let Some(measured) = self.measurement.currently_available_bytes() else {
            return MeasuredMemory::Unavailable;
        };
        let Some(deductions) = self
            .pending_reserved_bytes
            .get()
            .checked_add(self.foreground_reserve_bytes)
        else {
            return MeasuredMemory::Unavailable;
        };
        MeasuredMemory::Available {
            available_bytes: measured.saturating_sub(deductions),
        }
    }

    /// Freshly measures and holds `required_bytes` as an unsettled reservation.
    /// The returned guard releases it on cancellation or exactly once when the
    /// caller commits the actual allocation.
    pub fn reserve(
        &self,
        required_bytes: u64,
    ) -> Result<MemoryReservation<'_, M>, MemoryAdmissionError> {
        let measured = self.measured_memory();
        let MeasuredMemory::Available { available_bytes } = measured else {
            return Err(MemoryAdmissionError::Unavailable);
        };
        if required_bytes > available_bytes {
            return Err(MemoryAdmissionError::Insufficient {
                required_bytes,
                available_bytes,
            });
        }
        let pending = self
            .pending_reserved_bytes
            .get()
            .checked_add(required_bytes)
            .ok_or(MemoryAdmissionError::Unavailable)?;
        self.pending_reserved_bytes.set(pending);
        Ok(MemoryReservation {
            account: self,
            reserved_bytes: required_bytes,
            measured_before_reservation: measured,
            active: true,
        })
    }
}

/// An unsettled reservation. Dropping it releases the pending amount before
/// allocation; committing it does so after the new OS measurement contains the
/// actual resident allocation.
pub struct MemoryReservation<'a, M> {
    account: &'a MemoryAdmissionAccount<M>,
    reserved_bytes: u64,
    measured_before_reservation: MeasuredMemory,
    active: bool,
}

impl<M> MemoryReservation<'_, M> {
    /// The budget that the Model Manager compares with its manifest minimum.
    pub const fn measured_memory(&self) -> MeasuredMemory {
        self.measured_before_reservation
    }

    /// Marks the actual allocation as complete. Move semantics prevent a
    /// second commit; the next fresh OS measurement already contains the model.
    pub fn commit(mut self) {
        self.release();
    }

    fn release(&mut self) {
        if self.active {
            let pending = self
                .account
                .pending_reserved_bytes
                .get()
                .saturating_sub(self.reserved_bytes);
            self.account.pending_reserved_bytes.set(pending);
            self.active = false;
        }
    }
}

impl<M> Drop for MemoryReservation<'_, M> {
    fn drop(&mut self) {
        self.release();
    }
}
