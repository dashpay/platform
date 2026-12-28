//! What a call may still use, and what it cost so far.

use super::Interrupt;
use dashvm::Budget;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::UserFeeIncrease;
use dpp::smart_contract::receipt::ContractCallFailure;
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::smart_contract::ComputationUnits;
use dpp::version::system_limits::smart_contracts::SmartContractCallLimits;
use dpp::ProtocolError;

/// What one computation unit costs, and what everything together may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allowance {
    /// The most computation units the call may use.
    pub max_units: ComputationUnits,
    /// The most it may cost: units, the work of the host and the storage it takes.
    pub max_cost: Credits,
    /// What the signer pays more for processing, in percent.
    pub user_fee_increase: UserFeeIncrease,
}

/// What a call pays, and what it had the node do.
pub(super) struct Bill {
    pub(super) fee: FeeResult,
    /// The price of all the processing, which a call that ran out of credits pays in part.
    pub(super) work: Credits,
}

/// What the protocol version sets for the calls one meter counts.
#[derive(Clone, Copy)]
pub(super) struct Prices {
    pub(super) unit_price: Credits,
    /// What it takes to find out whether somebody can be refunded. The node charges for it after
    /// the call, so the call has to leave room for it.
    pub(super) refund_read_fee: Credits,
    /// The most processing the host does for one call, whoever pays for it.
    pub(super) max_host_fee: Credits,
}

/// Keeps a call within its allowance.
///
/// The guest counts units, the host counts credits, and both draw on the same credits. So the
/// guest is never given more units than the credits left can pay for: what is held back is
/// `withheld`.
pub(super) struct Meter {
    allowance: Allowance,
    prices: Prices,
    fees: FeeResult,
    withheld: ComputationUnits,
    /// The units used when they were last looked at.
    used: ComputationUnits,
    host_calls: u32,
    read_bytes: u64,
    writes: u32,
}

impl Meter {
    pub(super) fn new(allowance: Allowance, prices: Prices) -> Self {
        Self {
            allowance,
            prices,
            fees: FeeResult::default(),
            // Nothing is granted yet.
            withheld: allowance.max_units,
            used: 0,
            host_calls: 0,
            read_bytes: 0,
            writes: 0,
        }
    }

    /// The units a call starts with.
    pub(super) fn grant(&mut self) -> Result<ComputationUnits, Interrupt> {
        let affordable = self.affordable_units(0).ok_or(OUT_OF_FEE)?;
        let granted = affordable.min(self.allowance.max_units);
        self.withheld = self.allowance.max_units - granted;
        Ok(granted)
    }

    /// Takes back units the credits left no longer pay for, after the host worked.
    pub(super) fn settle(&mut self, budget: &mut Budget) -> Result<(), Interrupt> {
        let used = self.used_units(budget);
        let left = self.allowance.max_units - used;
        let affordable = self.affordable_units(used).ok_or(OUT_OF_FEE)?;
        budget.units = left.min(affordable);
        self.withheld = left - budget.units;
        Ok(())
    }

    /// The units used so far. None before they are granted.
    pub(super) fn used_units(&self, budget: &Budget) -> ComputationUnits {
        self.allowance
            .max_units
            .saturating_sub(self.withheld)
            .saturating_sub(budget.units)
    }

    /// Notes the units used so far, which leave less for the host.
    pub(super) fn note_used_units(&mut self, budget: &Budget) {
        self.used = self.used_units(budget);
    }

    /// Whether the guest could have gone on with more credits.
    pub(super) fn holds_units_back(&self) -> bool {
        self.withheld > 0
    }

    /// What the call costs, before the signer's fee increase. A call that failed left nothing in
    /// the state, so it pays for the work alone, and never more than it was allowed.
    pub(super) fn bill(
        mut self,
        units: ComputationUnits,
        succeeded: bool,
    ) -> Result<Bill, ProtocolError> {
        const OVERFLOW: ProtocolError = ProtocolError::Overflow("the cost of a call overflows");
        let processing_fee = units
            .checked_mul(self.prices.unit_price)
            .and_then(|fee| fee.checked_add(self.fees.processing_fee))
            .ok_or(OVERFLOW)?;
        let fee = if succeeded {
            self.fees.processing_fee = processing_fee;
            self.fees
        } else {
            let most = self.before_increase(self.allowance.max_cost);
            FeeResult::default_with_fees(0, processing_fee.min(most))
        };
        Ok(Bill {
            fee,
            work: processing_fee,
        })
    }

    /// Counts what the host did, and stops a call that cannot pay for it or has the host work too
    /// much.
    pub(super) fn charge(&mut self, fee: FeeResult) -> Result<(), Interrupt> {
        self.fees
            .checked_add_assign(fee)
            .map_err(|error| Interrupt::Fault(error.into()))?;
        within(
            self.fees.processing_fee <= self.prices.max_host_fee,
            ContractRequestRefusal::TooMuchWork,
        )?;
        self.credits_left().map(|_| ()).ok_or(OUT_OF_FEE)
    }

    /// Counts work before the host does it. A call that cannot have it done is not charged for it, and
    /// neither is the block.
    pub(super) fn charge_ahead(&mut self, fee: Credits) -> Result<(), Interrupt> {
        if fee <= self.left() {
            return self.charge(FeeResult::new_from_processing_fee(fee));
        }
        within(
            self.fees.processing_fee.saturating_add(fee) <= self.prices.max_host_fee,
            ContractRequestRefusal::TooMuchWork,
        )?;
        Err(OUT_OF_FEE)
    }

    /// The most processing the host may still do. `charge` or `settle` stops a call that had it
    /// do more.
    pub(super) fn left(&self) -> Credits {
        let used = self.used.saturating_mul(self.prices.unit_price);
        let under_the_limit = self
            .prices
            .max_host_fee
            .saturating_sub(self.fees.processing_fee);
        self.credits_left()
            .unwrap_or(0)
            .saturating_sub(used)
            .min(under_the_limit)
    }

    pub(super) fn count_host_call(
        &mut self,
        limits: &SmartContractCallLimits,
    ) -> Result<(), Interrupt> {
        self.host_calls = self.host_calls.saturating_add(1);
        within(
            self.host_calls <= limits.max_host_calls,
            ContractRequestRefusal::TooManyRequests,
        )
    }

    pub(super) fn count_write(
        &mut self,
        limits: &SmartContractCallLimits,
    ) -> Result<(), Interrupt> {
        self.writes = self.writes.saturating_add(1);
        within(
            self.writes <= limits.max_writes,
            ContractRequestRefusal::TooManyWrites,
        )
    }

    pub(super) fn count_read(
        &mut self,
        bytes: u64,
        limits: &SmartContractCallLimits,
    ) -> Result<(), Interrupt> {
        self.read_bytes = self.read_bytes.saturating_add(bytes);
        within(
            self.read_bytes <= limits.max_read_bytes,
            ContractRequestRefusal::TooMuchRead,
        )
    }

    /// How many units the credits pay for beside those `used`, or `None` when they do not even
    /// pay for what was done.
    fn affordable_units(&self, used: ComputationUnits) -> Option<ComputationUnits> {
        let units = self
            .credits_left()?
            .checked_div(self.prices.unit_price)
            .unwrap_or(ComputationUnits::MAX);
        units.checked_sub(used)
    }

    /// The credits left for processing beside what the host did, or `None` when that already costs
    /// too much.
    fn credits_left(&self) -> Option<Credits> {
        let for_processing = self
            .allowance
            .max_cost
            .checked_sub(self.fees.storage_fee)?
            .checked_sub(self.fees.archive_fee)?;
        let refund_reads =
            (self.fees.fee_refunds.0.len() as Credits).checked_mul(self.prices.refund_read_fee)?;
        self.before_increase(for_processing)
            .checked_sub(self.fees.processing_fee)?
            .checked_sub(refund_reads)
    }

    /// The most processing that costs no more than `credits` once the increase is added.
    fn before_increase(&self, credits: Credits) -> Credits {
        let percent = 100 + u128::from(self.allowance.user_fee_increase);
        // The percentage is at least 100, so this never exceeds `credits`.
        u64::try_from(u128::from(credits) * 100 / percent).unwrap_or(credits)
    }
}

const OUT_OF_FEE: Interrupt = Interrupt::Failure(ContractCallFailure::OutOfFee);

fn within(holds: bool, refusal: ContractRequestRefusal) -> Result<(), Interrupt> {
    if holds {
        Ok(())
    } else {
        Err(refusal.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::fee::epoch::CreditsPerEpoch;
    use dpp::fee::fee_result::refunds::FeeRefunds;
    use std::collections::BTreeMap;

    fn meter(max_units: u64, max_cost: u64, user_fee_increase: u16) -> Meter {
        Meter::new(
            Allowance {
                max_units,
                max_cost,
                user_fee_increase,
            },
            Prices {
                unit_price: 2,
                refund_read_fee: 10,
                max_host_fee: 100_000,
            },
        )
    }

    fn budget(units: u64) -> Budget {
        Budget {
            units,
            stack: 0,
            frames: 0,
            pages: 0,
            instances: 0,
        }
    }

    fn total(meter: Meter, units: u64, succeeded: bool) -> u64 {
        let increase = meter.allowance.user_fee_increase;
        let mut fee = meter.bill(units, succeeded).expect("should fit").fee;
        fee.apply_user_fee_increase(increase);
        fee.total_base_fee()
    }

    #[test]
    fn should_grant_no_more_units_than_the_credits_pay_for() {
        assert!(matches!(meter(100, 1_000, 0).grant(), Ok(100)));
        assert!(matches!(meter(1_000, 1_000, 0).grant(), Ok(500)));
        assert!(matches!(meter(1_000, 1_000, 100).grant(), Ok(250)));
    }

    #[test]
    fn should_let_the_guest_and_the_host_draw_on_the_same_credits() {
        let mut meter = meter(1_000, 1_000, 25);
        let mut budget = budget(meter.grant().ok().expect("should grant"));
        assert_eq!(budget.units, 400);
        budget.units -= 100;
        assert!(meter.charge(FeeResult::default_with_fees(100, 300)).is_ok());
        assert!(meter.settle(&mut budget).is_ok());
        // (1000 - 100) / 1.25 = 720, less 300 for the host and 200 for the units
        assert_eq!(budget.units, 110);
        assert_eq!(meter.used_units(&budget), 100);
        meter.note_used_units(&budget);
        assert_eq!(meter.left(), 220);

        budget.units = 0;
        assert_eq!(meter.used_units(&budget), 210);
        assert_eq!(total(meter, 210, true), 1_000);
    }

    #[test]
    fn should_stop_a_call_whose_host_work_costs_more_than_is_left() {
        let mut meter = meter(1_000, 1_000, 0);
        let budget = budget(meter.grant().ok().expect("should grant"));
        assert_eq!(meter.left(), 1_000);
        assert!(matches!(
            meter.charge(FeeResult::default_with_fees(0, 1_001)),
            Err(Interrupt::Failure(ContractCallFailure::OutOfFee))
        ));
        assert_eq!(meter.left(), 0);
        let used = meter.used_units(&budget);
        assert_eq!(used, 0);
        assert_eq!(total(meter, used, false), 1_000);
    }

    #[test]
    fn should_stop_a_call_that_has_the_host_work_too_much_however_much_it_pays() {
        let mut meter = meter(1_000, 1_000_000, 0);
        let mut budget = budget(meter.grant().ok().expect("should grant"));
        assert!(meter
            .charge(FeeResult::default_with_fees(500_000, 100_000))
            .is_ok());
        assert!(meter.settle(&mut budget).is_ok());
        assert_eq!(meter.left(), 0);
        assert!(matches!(
            meter.charge(FeeResult::default_with_fees(0, 1)),
            Err(Interrupt::Failure(ContractCallFailure::Request {
                refusal: ContractRequestRefusal::TooMuchWork
            }))
        ));
    }

    #[test]
    fn should_tell_the_work_of_a_call_that_cannot_pay_for_it() {
        let mut meter = meter(1_000, 1_000, 25);
        assert!(meter
            .charge(FeeResult::default_with_fees(0, 50_000))
            .is_err());
        let bill = meter.bill(100, false).expect("should fit");
        assert_eq!(bill.fee.processing_fee, 800);
        assert_eq!(bill.work, 50_200);
    }

    #[test]
    fn should_not_count_work_that_was_refused_ahead() {
        let mut meter = meter(1_000, 1_000, 0);
        let mut budget = budget(meter.grant().ok().expect("should grant"));
        budget.units -= 300;
        meter.note_used_units(&budget);
        assert!(matches!(
            meter.charge_ahead(401),
            Err(Interrupt::Failure(ContractCallFailure::OutOfFee))
        ));
        assert!(matches!(
            meter.charge_ahead(100_001),
            Err(Interrupt::Failure(ContractCallFailure::Request {
                refusal: ContractRequestRefusal::TooMuchWork
            }))
        ));
        assert!(meter.charge_ahead(400).is_ok());
        assert_eq!(meter.left(), 0);
        assert!(meter.settle(&mut budget).is_ok());
        assert_eq!(meter.bill(300, true).expect("should fit").work, 1_000);
    }

    #[test]
    fn should_leave_room_for_the_reads_that_decide_on_refunds() {
        let mut meter = meter(1_000, 1_000, 25);
        let mut budget = budget(meter.grant().ok().expect("should grant"));
        let freed = |owner: u8| FeeResult {
            fee_refunds: FeeRefunds(BTreeMap::from([([owner; 32], CreditsPerEpoch::default())])),
            ..FeeResult::default_with_fees(0, 100)
        };
        for owner in [1, 1, 2] {
            assert!(meter.charge(freed(owner)).is_ok());
        }
        assert!(meter.settle(&mut budget).is_ok());
        // 1000 / 1.25 = 800, less 300 for the host and 10 for each of the two owners
        assert_eq!(meter.left(), 480);
        assert_eq!(budget.units, 240);
    }

    #[test]
    fn should_not_bill_a_failed_call_for_storage() {
        let mut meter = meter(1_000, 1_000, 0);
        assert!(meter.charge(FeeResult::default_with_fees(700, 100)).is_ok());
        assert_eq!(total(meter, 10, false), 120);
    }
}
