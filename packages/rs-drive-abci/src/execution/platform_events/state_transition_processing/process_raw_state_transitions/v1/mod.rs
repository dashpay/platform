use super::super::pair_decode_error::pair_decode_error;
use super::super::process_batch::{eligible, BatchRewinds};
use super::super::StateTransitionAwareError;
#[cfg(test)]
use super::test_fault_injection;
use super::v0::token_shielded_pools_touched;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::batch_phase::BatchPhase;
use crate::execution::types::contract_work::ContractWork;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, SplitStateTransitionAuthorization, StateTransitionAuthorization, WitnessOmitted,
};
use crate::execution::validation::state_transition::processor::{
    process_state_transition, v1::execute_state_transition,
};
use crate::metrics::{state_transition_execution_histogram, HistogramTiming};
use crate::platform_types::block_proposal::{witness_entry_size, BlockTransactions};
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::state_transitions_processing_result::{
    NotExecutedReason, StateTransitionExecutionResult, StateTransitionsProcessingResult,
};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::codes::ErrorWithCode;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::state_transition::split_form::{
    DecodedStateTransition, RawStateTransition, SplitStateTransition,
};
use dpp::util::hash::hash_single;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use drive::grovedb::Transaction;
use std::time::Instant;

impl<C: CoreRPCLike> Platform<C> {
    /// Authorize in transaction order against the current block transaction.
    /// Admission caches and proof reservations have no role in a block.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn process_raw_state_transitions_v1(
        &self,
        block: BlockTransactions<'_>,
        state: &PlatformState,
        block_info: &BlockInfo,
        proposing: bool,
        timer: Option<&HistogramTiming>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransitionsProcessingResult, Error> {
        let platform = PlatformRef {
            drive: &self.drive,
            state,
            config: &self.config,
            core_rpc: &self.core_rpc,
        };
        // Genesis reuses the InitChain transaction and its single savepoint.
        // At later heights each round starts a fresh transaction and can keep savepoints.
        let rollback = proposing && block_info.height != self.config.abci.genesis_height;
        let mut results = StateTransitionsProcessingResult::default();
        let mut rewinds = BatchRewinds::default();
        let phase = BatchPhase::from_block(block, proposing);
        let mut mints = 0;
        let contract_work = ContractWork::default();
        // Empty entries also count once any kept transaction needs a sidecar.
        let mut encoded = 0usize;
        let mut has_sidecar = false;
        for (index, tx) in block.txs.iter().enumerate() {
            if proposing
                && timer.is_some_and(|timer| {
                    timer.elapsed().as_millis()
                        > u128::from(
                            self.config
                                .abci
                                .proposer_tx_processing_time_limit
                                .unwrap_or(u16::MAX),
                        )
                })
            {
                results.add(StateTransitionExecutionResult::NotExecuted(
                    NotExecutedReason::ProposerRanOutOfTime,
                ))?;
                continue;
            }
            let start = Instant::now();
            let witness = block
                .witnesses
                .map(|entries| entries.get(index).map(Vec::as_slice).unwrap_or_default());
            let entry = witness.unwrap_or_default();
            let next_size = encoded.saturating_add(witness_entry_size(entry));
            let next_sidecar = has_sidecar || !entry.is_empty();
            let pair = RawStateTransition {
                transaction: tx.clone(),
                witness: witness.map(<[u8]>::to_vec),
            };
            let decoded = match pair.decode(None, platform_version) {
                Ok(decoded) => decoded,
                Err(error) => {
                    results.add(StateTransitionExecutionResult::UnpaidConsensusError(
                        pair_decode_error(error),
                    ))?;
                    continue;
                }
            };
            let transition = match &decoded {
                DecodedStateTransition::Legacy(st) => st,
                DecodedStateTransition::Split(SplitStateTransition::V0(split)) => &split.transition,
            };
            let name = transition.name();
            let pools = token_shielded_pools_touched(transition);
            let batch_trial = eligible(transition, platform_version);
            let witness_budget_exceeded = proposing && next_sidecar && next_size > block.budget;
            let result = if batch_trial {
                // The batch journal owns rollback. Never nest it inside the native
                // proposer savepoint or swallow a fatal journal error.
                let split = match &decoded {
                    DecodedStateTransition::Legacy(_) => None,
                    DecodedStateTransition::Split(SplitStateTransition::V0(pair)) => Some(pair),
                };
                self.process_batch(
                    &platform,
                    transition,
                    tx.len() as u64,
                    split,
                    phase,
                    witness_budget_exceeded,
                    &mut rewinds,
                    &contract_work,
                    block_info,
                    transaction,
                    platform_version,
                )?
            } else {
                let validate = || match decoded {
                    DecodedStateTransition::Legacy(st) => process_state_transition(
                        &platform,
                        block_info,
                        st,
                        ArchiveBytes {
                            tx_bytes: tx.len() as u64,
                            declared_witness_bytes: 0,
                        },
                        &contract_work,
                        Some(transaction),
                    ),
                    DecodedStateTransition::Split(SplitStateTransition::V0(split)) => {
                        let input = match ExecutionInput::from_split_form(&split, platform_version)
                        {
                            Ok(input) => input.with_contract_work(contract_work.clone()),
                            Err(ProtocolError::ConsensusError(error)) => {
                                return Ok(ConsensusValidationResult::new_with_error(*error))
                            }
                            Err(error) => return Err(error.into()),
                        };
                        let strict =
                            SplitStateTransitionAuthorization::new(&split, platform_version);
                        let authorization: &dyn StateTransitionAuthorization = if witness.is_some()
                        {
                            &strict
                        } else {
                            &WitnessOmitted
                        };
                        execute_state_transition(
                            &platform,
                            block_info,
                            &input,
                            authorization,
                            Some(transaction),
                            platform_version,
                        )
                    }
                };

                if rollback {
                    transaction.set_savepoint();
                }
                let mints_at_savepoint = mints;
                let result = validate()
                    .map(|validation_result| {
                        // Only an authorized transaction can be delayed for lack of
                        // space. An unpaid refusal has no event and must be removed.
                        if witness_budget_exceeded && validation_result.data.is_some() {
                            return StateTransitionExecutionResult::NotExecuted(
                                NotExecutedReason::WitnessBudgetExceeded,
                            );
                        }
                        self.process_validation_result(
                            &platform,
                            tx,
                            &name,
                            validation_result,
                            block_info,
                            transaction,
                            &mut mints,
                            platform_version,
                        )
                        .unwrap_or_else(error_to_internal_error_execution_result)
                    })
                    .map_err(|error| StateTransitionAwareError {
                        error,
                        raw_state_transition: tx,
                        state_transition_name: Some(name.to_string()),
                    })
                    .unwrap_or_else(error_to_internal_error_execution_result);

                #[cfg(test)]
                let result = test_fault_injection::maybe_override(result);

                if rollback {
                    match &result {
                        StateTransitionExecutionResult::InternalError(_)
                        | StateTransitionExecutionResult::UnpaidConsensusError(_) => {
                            // A removed record must leave no writes, minted credits
                            // or cached contract definitions in the proposed block.
                            transaction
                                .rollback_to_savepoint()
                                .map_err(drive::grovedb::error::Error::StorageError)?;
                            mints = mints_at_savepoint;
                            self.drive
                                .cache
                                .data_contracts
                                .drop_block_modified_entries();
                        }
                        // Kept records retain their writes. A delayed record never
                        // reaches settlement and has no writes to rewind.
                        StateTransitionExecutionResult::SuccessfulExecution { .. }
                        | StateTransitionExecutionResult::PaidConsensusError { .. }
                        | StateTransitionExecutionResult::NotExecuted(_) => {}
                    }
                }
                result
            };
            if transaction.is_poisoned() {
                return Err(ExecutionError::CandidateStateUnrecoverable.into());
            }
            let code = match &result {
                StateTransitionExecutionResult::SuccessfulExecution { .. } => {
                    results.add_token_shielded_pools_touched(pools);
                    0
                }
                StateTransitionExecutionResult::PaidConsensusError { error, .. }
                | StateTransitionExecutionResult::UnpaidConsensusError(error) => error.code(),
                StateTransitionExecutionResult::InternalError(_)
                | StateTransitionExecutionResult::NotExecuted(_) => 1,
            };
            let kept = matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
                    | StateTransitionExecutionResult::PaidConsensusError { .. }
            );
            if kept {
                encoded = next_size;
                has_sidecar = next_sidecar;
            }
            state_transition_execution_histogram(start.elapsed(), &name, code);
            results.add(result)?;
            if batch_trial && !proposing && !kept {
                break;
            }
        }
        results.set_credit_mints(mints);
        Ok(results)
    }
}

fn error_to_internal_error_execution_result(
    error_with_st: StateTransitionAwareError,
) -> StateTransitionExecutionResult {
    // Only code of contracts runs out of them, so no protocol version before 17 gets here.
    if let Error::Execution(ExecutionError::BlockContractWorkExhausted) = error_with_st.error {
        return StateTransitionExecutionResult::NotExecuted(
            NotExecutedReason::ContractUnitsExhausted,
        );
    }

    if tracing::enabled!(tracing::Level::ERROR) {
        let st_hash = hex::encode(hash_single(error_with_st.raw_state_transition));

        tracing::error!(
            error = ?error_with_st.error,
            raw_state_transition = ?error_with_st.raw_state_transition,
            st_hash,
            "Failed to process {} state transition ({}) : {}",
            error_with_st.state_transition_name.unwrap_or_else(|| "unknown".to_string()),
            st_hash,
            error_with_st.error,
        );
    }

    StateTransitionExecutionResult::InternalError(error_with_st.error.to_string())
}
