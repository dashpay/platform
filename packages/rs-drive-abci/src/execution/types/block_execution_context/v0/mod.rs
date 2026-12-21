use crate::execution::types::block_state_info::BlockStateInfo;
use std::collections::{BTreeMap, BTreeSet};

use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::withdrawal::unsigned_withdrawal_txs::v0::UnsignedWithdrawalTxs;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use tenderdash_abci::proto::abci::{ExecTxResult, ResponsePrepareProposal};
use tenderdash_abci::proto::types::{ConsensusParams, PartSetHeader};

/// A prepared proposal or the accepted verdict for a proposal with a sidecar.
///
/// Tenderdash computes the block hash only once `PrepareProposal` has returned, so the context
/// left behind carries no block hash and `ProcessProposal` has to recognise the prepared block
/// by the inputs it executed instead. Most of those are kept elsewhere already — height, round,
/// block time, proposer and core chain locked height in the block state info, the transactions
/// and the core chain lock update in the response. The remaining inputs identify the vote,
/// validator set and witness context.
#[derive(Debug, Clone)]
pub struct ProposerResults {
    /// Archive fees of the prepared results before ABCI folds them into gas.
    #[cfg(any(test, feature = "mocks"))]
    pub archive_fees: Credits,
    /// Execution results and the corresponding records in proposal order.
    pub response: ResponsePrepareProposal,
    /// The app version this node voted for in the block it prepared.
    /// `update_validator_proposed_app_version` writes it to state, so it moves the app hash.
    pub proposed_app_version: u64,
    /// The quorum the prepared block's unsigned withdrawal transactions were built against,
    /// and which is asked to sign them on extend vote.
    pub validator_set_quorum_hash: [u8; 32],
    /// Whether Tenderdash withheld the sidecar on committed replay.
    pub witnesses_omitted: bool,
    /// Part-set commitment, which the block hash does not cover.
    pub witness_part_set_header: Option<PartSetHeader>,
}

/// V0 of the Block execution context
#[derive(Debug, Clone)]
pub struct BlockExecutionContextV0 {
    /// Block info
    pub block_state_info: BlockStateInfo,
    /// Epoch info
    pub epoch_info: EpochInfo,
    /// Unsigned withdrawal transactions to be available for extend and verify votes handlers
    pub unsigned_withdrawal_transactions: UnsignedWithdrawalTxs,
    /// Recent address balance changes
    pub block_address_balance_changes: BTreeMap<PlatformAddress, Credits>,
    /// Block state
    pub block_platform_state: PlatformState,
    /// Reusable proposal results, bound to the execution inputs and sidecar.
    pub proposer_results: Option<ProposerResults>,
    /// The full effective set after this block's update. Discarded with the proposal
    /// unless FinalizeBlock commits this context.
    pub consensus_params_record: Option<Box<ConsensusParams>>,
    /// The positions, among the block's transactions, of those the block holds as paid
    /// failures: each was refused with a consensus error and paid its fee, and did nothing it
    /// asked for. Not consensus: only the proving of registered state transitions reads it,
    /// to leave them out.
    pub paid_failures: BTreeSet<usize>,
}

/// The positions in `tx_results` of the paid failures, when `tx_results` are the execution
/// results of the `block_transactions` transactions a block keeps, one for each, in block
/// order: a transaction a block keeps either executed, with code 0, or was refused with a
/// consensus error and paid its fee.
///
/// When there is not one result for each of the block's transactions, a position here is not a
/// position in the block, so none is given: the proving then leaves no transaction out, as
/// before it knew of paid failures.
pub(crate) fn paid_failures_among(
    tx_results: &[ExecTxResult],
    block_transactions: usize,
) -> BTreeSet<usize> {
    if tx_results.len() != block_transactions {
        return BTreeSet::new();
    }
    tx_results
        .iter()
        .enumerate()
        .filter(|(_, tx_result)| tx_result.code != 0)
        .map(|(position, _)| position)
        .collect()
}

/// A trait defining getter methods for interacting with a BlockExecutionContextV0.
pub trait BlockExecutionContextV0Getters {
    /// Returns the block_state_info field.
    fn block_state_info(&self) -> &BlockStateInfo;

    /// Returns a reference of the epoch_info field.
    fn epoch_info(&self) -> &EpochInfo;

    /// Returns a reference of the withdrawal_transactions field.
    fn unsigned_withdrawal_transactions(&self) -> &UnsignedWithdrawalTxs;

    /// Returns a reference of the block_platform_state field.
    fn block_platform_state(&self) -> &PlatformState;

    /// Returns a reference of the proposer_results field.
    fn proposer_results(&self) -> Option<&ProposerResults>;

    /// The complete set to persist on commit, if this proposal changes it.
    fn consensus_params_record(&self) -> Option<&ConsensusParams>;

    /// The positions, among the block's transactions, of its paid failures.
    fn paid_failures(&self) -> &BTreeSet<usize>;
}

/// A trait defining setter methods for interacting with a BlockExecutionContextV0.
pub trait BlockExecutionContextV0Setters {
    /// Sets the block_state_info field.
    fn set_block_state_info(&mut self, info: BlockStateInfo);

    /// Sets the epoch_info field.
    fn set_epoch_info(&mut self, info: EpochInfo);

    /// Sets the withdrawal_transactions field.
    fn set_unsigned_withdrawal_transactions(&mut self, transactions: UnsignedWithdrawalTxs);

    /// Sets the block_platform_state field.
    fn set_block_platform_state(&mut self, state: PlatformState);

    /// Sets the proposer_results field.
    fn set_proposer_results(&mut self, results: Option<ProposerResults>);

    /// Attach the effective set to this proposal without changing committed state.
    fn set_consensus_params_record(&mut self, params: ConsensusParams);

    /// Sets the positions, among the block's transactions, of its paid failures.
    fn set_paid_failures(&mut self, paid_failures: BTreeSet<usize>);
}

/// A trait defining methods for interacting with a BlockExecutionContextV0.
pub trait BlockExecutionContextV0MutableGetters {
    /// Returns a mutable reference to the block_state_info field.
    fn block_state_info_mut(&mut self) -> &mut BlockStateInfo;

    /// Returns a mutable reference to the epoch_info field.
    fn epoch_info_mut(&mut self) -> &mut EpochInfo;

    /// Returns a mutable reference to the block_platform_state field.
    fn block_platform_state_mut(&mut self) -> &mut PlatformState;

    /// Returns a mutable reference to the proposer_results field.
    fn proposer_results_mut(&mut self) -> Option<&mut ProposerResults>;

    /// Returns a mut reference of the withdrawal_transactions field.
    fn unsigned_withdrawal_transactions_mut(&mut self) -> &mut UnsignedWithdrawalTxs;
}

/// A trait defining methods for interacting with a BlockExecutionContextV0.
pub trait BlockExecutionContextV0OwnedGetters {
    /// Consumes the BlockExecutionContextV0 and returns the block_state_info field.
    fn block_state_info_owned(self) -> BlockStateInfo;

    /// Consumes the BlockExecutionContextV0 and returns the epoch_info field.
    fn epoch_info_owned(self) -> EpochInfo;

    /// Consumes the BlockExecutionContextV0 and returns the block_platform_state field.
    fn block_platform_state_owned(self) -> PlatformState;

    /// Consumes the BlockExecutionContextV0 and returns the proposer_results field.
    fn proposer_results_owned(self) -> Option<ProposerResults>;
}

impl BlockExecutionContextV0Getters for BlockExecutionContextV0 {
    /// Returns a reference to the block_state_info field.
    fn block_state_info(&self) -> &BlockStateInfo {
        &self.block_state_info
    }

    /// Returns a reference to the epoch_info field.
    fn epoch_info(&self) -> &EpochInfo {
        &self.epoch_info
    }

    /// Returns a reference to the unsigned withdrawal transactions
    fn unsigned_withdrawal_transactions(&self) -> &UnsignedWithdrawalTxs {
        &self.unsigned_withdrawal_transactions
    }

    /// Returns a reference to the block_platform_state field.
    fn block_platform_state(&self) -> &PlatformState {
        &self.block_platform_state
    }

    /// Returns a reference to the proposer_results field.
    fn proposer_results(&self) -> Option<&ProposerResults> {
        self.proposer_results.as_ref()
    }

    fn consensus_params_record(&self) -> Option<&ConsensusParams> {
        self.consensus_params_record.as_deref()
    }

    fn paid_failures(&self) -> &BTreeSet<usize> {
        &self.paid_failures
    }
}

impl BlockExecutionContextV0Setters for BlockExecutionContextV0 {
    /// Sets the block_state_info field.
    fn set_block_state_info(&mut self, info: BlockStateInfo) {
        self.block_state_info = info;
    }
    /// Sets the epoch_info field.
    fn set_epoch_info(&mut self, info: EpochInfo) {
        self.epoch_info = info;
    }
    /// Sets the withdrawal_transactions field.
    fn set_unsigned_withdrawal_transactions(&mut self, transactions: UnsignedWithdrawalTxs) {
        self.unsigned_withdrawal_transactions = transactions;
    }
    /// Sets the block_platform_state field.
    fn set_block_platform_state(&mut self, state: PlatformState) {
        self.block_platform_state = state;
    }
    /// Sets the proposer_results field.
    fn set_proposer_results(&mut self, results: Option<ProposerResults>) {
        self.proposer_results = results;
    }

    fn set_consensus_params_record(&mut self, params: ConsensusParams) {
        self.consensus_params_record = Some(Box::new(params));
    }

    fn set_paid_failures(&mut self, paid_failures: BTreeSet<usize>) {
        self.paid_failures = paid_failures;
    }
}

impl BlockExecutionContextV0MutableGetters for BlockExecutionContextV0 {
    /// Returns a mutable reference to the block_state_info field.
    fn block_state_info_mut(&mut self) -> &mut BlockStateInfo {
        &mut self.block_state_info
    }

    /// Returns a mutable reference to the epoch_info field.
    fn epoch_info_mut(&mut self) -> &mut EpochInfo {
        &mut self.epoch_info
    }

    /// Returns a mutable reference to the block_platform_state field.
    fn block_platform_state_mut(&mut self) -> &mut PlatformState {
        &mut self.block_platform_state
    }

    /// Returns a mutable reference to the proposer_results field.
    fn proposer_results_mut(&mut self) -> Option<&mut ProposerResults> {
        self.proposer_results.as_mut()
    }

    fn unsigned_withdrawal_transactions_mut(&mut self) -> &mut UnsignedWithdrawalTxs {
        &mut self.unsigned_withdrawal_transactions
    }
}

impl BlockExecutionContextV0OwnedGetters for BlockExecutionContextV0 {
    /// Consumes the object and returns the owned `BlockStateInfo`.
    fn block_state_info_owned(self) -> BlockStateInfo {
        self.block_state_info
    }

    /// Consumes the object and returns the owned `EpochInfo`.
    fn epoch_info_owned(self) -> EpochInfo {
        self.epoch_info
    }

    /// Consumes the object and returns the owned `PlatformState`.
    fn block_platform_state_owned(self) -> PlatformState {
        self.block_platform_state
    }

    /// Consumes the object and returns the owned `ProposerResults`.
    fn proposer_results_owned(self) -> Option<ProposerResults> {
        self.proposer_results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(code: u32) -> ExecTxResult {
        ExecTxResult {
            code,
            ..Default::default()
        }
    }

    #[test]
    fn should_give_the_positions_of_the_paid_failures_of_a_block() {
        let tx_results = [result(0), result(10212), result(0), result(40105)];
        assert_eq!(paid_failures_among(&tx_results, 4), BTreeSet::from([1, 3]));
    }

    /// Results that are not one for each of the block's transactions do not index the block,
    /// so no transaction is left out on their word.
    #[test]
    fn should_give_no_position_when_the_results_are_not_one_for_each_transaction() {
        let tx_results = [result(0), result(10212)];
        assert!(paid_failures_among(&tx_results, 3).is_empty());
        assert!(paid_failures_among(&tx_results, 1).is_empty());
    }
}
