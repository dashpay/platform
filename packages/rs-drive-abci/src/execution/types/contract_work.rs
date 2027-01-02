use crate::error::execution::ExecutionError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::smart_contract::ComputationUnits;
use dpp::version::PlatformVersion;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// What the state transitions of a block have had contracts do so far, for calls and for
/// predicates. Its clones count together.
#[derive(Debug, Clone, Default)]
pub struct ContractWork(Arc<Counters>);

#[derive(Debug, Default)]
struct Counters {
    units: AtomicU64,
    processing_fee: AtomicU64,
}

/// An amount of work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkDone {
    /// The computation units it used.
    pub units: ComputationUnits,
    /// What processing it cost: the units, and what the host did.
    pub processing_fee: Credits,
}

impl PartialEq for ContractWork {
    fn eq(&self, other: &Self) -> bool {
        self.done() == other.done()
    }
}

impl ContractWork {
    /// The work done so far.
    pub fn done(&self) -> WorkDone {
        WorkDone {
            units: self.0.units.load(Ordering::Relaxed),
            processing_fee: self.0.processing_fee.load(Ordering::Relaxed),
        }
    }

    /// Counts the most units a call may use before it runs, and fails before anything is done
    /// when they don't fit in what is left of the block. What the host does for the call beside
    /// them is only known afterwards, so the last call of a block may go beyond its limit, by no
    /// more than a call may have the host do.
    ///
    /// [`Self::settle`] puts what the call really did in its place. A call that ends in an error
    /// never gets there: its transition leaves the block, but the node did the work, and an
    /// attacker could repeat it.
    pub fn reserve(
        &self,
        units: ComputationUnits,
        platform_version: &PlatformVersion,
    ) -> Result<WorkDone, Error> {
        let limits = &drive_contracts::profile::limits(platform_version)?.call;
        let price = platform_version.fee_version.smart_contract.unit_price;
        let reserved = WorkDone {
            units,
            processing_fee: units.saturating_mul(price),
        };
        let done = self.done();
        let processing_fee = done.processing_fee.saturating_add(reserved.processing_fee);
        if done.units.saturating_add(units) > limits.max_units_per_block
            || processing_fee > limits.max_processing_fee_per_block
        {
            return Err(ExecutionError::BlockContractWorkExhausted.into());
        }
        self.settle(WorkDone::default(), reserved);
        Ok(reserved)
    }

    /// Counts what was done instead of what was reserved for it.
    pub fn settle(&self, reserved: WorkDone, done: WorkDone) {
        let swap = |counter: &AtomicU64, reserved: u64, done: u64| {
            let rest = counter.load(Ordering::Relaxed).saturating_sub(reserved);
            counter.store(rest.saturating_add(done), Ordering::Relaxed);
        };
        swap(&self.0.units, reserved.units, done.units);
        swap(
            &self.0.processing_fee,
            reserved.processing_fee,
            done.processing_fee,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_leave_no_more_to_a_block_than_its_limits() {
        let platform_version = PlatformVersion::latest();
        let limits = &platform_version
            .system_limits
            .smart_contracts
            .as_ref()
            .expect("expected limits")
            .call;
        let nothing = WorkDone::default();
        let after = |units, processing_fee| {
            let work = ContractWork::default();
            let done = WorkDone {
                units,
                processing_fee,
            };
            work.clone().settle(nothing, done);
            assert_eq!(work.done(), done);
            work
        };
        let is_left = |work: &ContractWork, units| {
            let reserved = work.reserve(units, platform_version);
            reserved
                .map(|reserved| work.settle(reserved, nothing))
                .is_ok()
        };
        let most = limits.max_units_per_block;
        assert!(is_left(&after(0, 0), most));
        assert!(!is_left(&after(0, 0), most + 1));
        assert!(!is_left(&after(1, 0), most), "a unit is gone");
        let price = platform_version.fee_version.smart_contract.unit_price;
        let busy = after(1, limits.max_processing_fee_per_block - 10 * price);
        assert!(is_left(&busy, 10));
        assert!(!is_left(&busy, 11), "the host did the rest");
    }

    #[test]
    fn should_count_a_call_that_ends_in_an_error_at_the_most_it_could_do() {
        let platform_version = PlatformVersion::latest();
        let price = platform_version.fee_version.smart_contract.unit_price;
        let work = ContractWork::default();
        let reserved = work
            .reserve(1_000, platform_version)
            .expect("expected room");
        let most = WorkDone {
            units: 1_000,
            processing_fee: 1_000 * price,
        };
        assert_eq!((work.done(), reserved), (most, most));
        let done = WorkDone {
            units: 10,
            processing_fee: 5_000_000,
        };
        work.settle(reserved, done);
        assert_eq!(work.done(), done);
    }
}
