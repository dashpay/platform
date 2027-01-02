/// Batch authorization during block execution.
pub mod batch_phase;
/// The block execution context
pub mod block_execution_context;
/// A structure representing block fees
pub(crate) mod block_fees;
/// Block state info
pub mod block_state_info;
/// What check tx reserves for work a block bills where check tx validated no state
pub(in crate::execution) mod check_tx_reservation;
/// What a block has contracts do
pub mod contract_work;
/// Distributions made at an epoch change.
pub(in crate::execution) mod epoch_change_fee_distribution_outcome;
/// An execution event
pub(in crate::execution) mod execution_event;
/// A structure representing the context of the execution of a state transition
pub(in crate::execution) mod execution_operation;
/// A structure showing the storage and processing fees in a pool
pub(in crate::execution) mod fees_in_pools;
/// Changes to a masternode identity.
pub(in crate::execution) mod masternode_key_changes;
/// The outcome of processing block fees
pub(in crate::execution) mod processed_block_fees_outcome;
/// Proposer payouts
pub(in crate::execution) mod proposer_payouts;
/// The contract bounds of the key that signed a call of a contract
pub mod signing_key_bounds;
/// The usage limits of the key that signed a state transition
pub mod signing_key_limits;
/// A structure representing the context of the execution of a state transition
pub mod state_transition_execution_context;
/// A structure used in the distribution of storage fees
pub(in crate::execution) mod storage_fee_distribution_outcome;
/// A structure representing an unpaid epoch
pub(in crate::execution) mod unpaid_epoch;
/// A structure representing the outcome of updating a masternode list in the state
pub(in crate::execution) mod update_state_masternode_list_outcome;

/// A container for the state transitions
pub(in crate::execution) mod state_transition_container;
