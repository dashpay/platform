use crate::version::fee::state_transition_min_fees::v1::STATE_TRANSITION_MIN_FEES_VERSION1;
use crate::version::fee::state_transition_min_fees::StateTransitionMinFees;

/// Introduced in protocol version 16 (5.2).
pub const STATE_TRANSITION_MIN_FEES_VERSION2: StateTransitionMinFees = StateTransitionMinFees {
    // changed: 400,000,000 before. Wallets leave this much behind when they withdraw everything,
    // so it is close to the most a withdrawal needs beside its amount: the fee estimated before
    // execution, which is above the fee charged. The test
    // `should_withdraw_all_but_the_minimum_fee` of drive-abci fails when it no longer covers that.
    credit_withdrawal: 340_000_000,
    ..STATE_TRANSITION_MIN_FEES_VERSION1
};
