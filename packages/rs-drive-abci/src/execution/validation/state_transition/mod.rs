/// Authorization of a state transition, separated from its execution.
pub mod authorization;
pub(crate) mod check_tx_verification;
mod common;
pub(in crate::execution) use common::asset_lock::top_up::spendable_after_top_up;
pub(in crate::execution) use common::validate_state_transition_identity_signed::{
    recheck_batch_key, ValidateStateTransitionIdentitySignature,
};
/// State transition processor.
pub mod processor;
mod state_transitions;
/// Transforming a state transition into a state transition action
pub mod transformer;

pub use state_transitions::*;

#[cfg(test)]
pub(in crate::execution) use state_transitions::tests;
