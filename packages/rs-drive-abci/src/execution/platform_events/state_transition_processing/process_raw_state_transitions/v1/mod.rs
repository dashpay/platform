use super::super::pair_decode_error::pair_decode_error;
use super::super::process_batch::{eligible, BatchRewinds};
use super::super::StateTransitionAwareError;
use super::random_draws::{random_draw_work_limit, RandomDraws};
#[cfg(test)]
use super::test_fault_injection;
use super::v0::token_shielded_pools_touched;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::engine::order_rules::{static_cost, Entry, Expiry, RunRoom};
use crate::execution::types::batch_phase::BatchPhase;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, SplitStateTransitionAuthorization, StateTransitionAuthorization, WitnessOmitted,
};
use crate::execution::validation::state_transition::processor::{
    process_state_transition, v1::execute_state_transition,
};
use crate::metrics::{state_transition_execution_histogram, HistogramTiming};
use crate::platform_types::block_proposal::{
    witness_entry_size, BlockTransactions, NextTransaction, OrderedRunEnd,
};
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
        // Empty entries also count once any kept transaction needs a sidecar.
        let mut encoded = 0usize;
        let mut has_sidecar = false;
        let mut is_over = false;
        let mut has_run = false;
        let random_draw_work_limit = random_draw_work_limit(state, platform_version)?;
        let mut random_draw_work: u32 = 0;
        let costs = platform_version
            .consensus
            .ordering
            .map(|orders| orders.costs);
        let costs = costs.filter(|_| block.ordered.is_some());
        let mut room = costs.map(|costs| (RunRoom::new(costs), costs));
        for (index, tx) in block.txs.iter().enumerate() {
            if let Some(run) = block.ordered {
                let is_left_out = run.without.contains(&index);
                if !is_left_out && !is_over {
                    match (run.next)(index) {
                        NextTransaction::Run => has_run = true,
                        NextTransaction::Finish => is_over = true,
                        NextTransaction::Stop => {
                            return Err(run_ended(OrderedRunEnd::Stopped));
                        }
                    }
                }
                if is_left_out || is_over {
                    results.add(StateTransitionExecutionResult::NotExecuted(
                        NotExecutedReason::LeftOutOfOrder,
                    ))?;
                    continue;
                }
            }
            // An order runs in full, however long it takes.
            if proposing
                && block.ordered.is_none()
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
            // What the types of documents cost is in no order, so nobody could judge it before.
            if let Some((room, costs)) = &mut room {
                let size = tx.len() + entry.len();
                let stated = static_cost(transition, size, costs);
                let expiry = Expiry::At {
                    time_ms: block_info.time_ms,
                    room: u64::MAX,
                };
                let entry = room.enter(stated, |most| {
                    self.read_cost(
                        transition,
                        most,
                        Some(transaction),
                        expiry,
                        costs,
                        platform_version,
                    )
                });
                let entry = entry.map_err(|error| match error.is_local_failure() {
                    true => run_ended(OrderedRunEnd::Failed(index)),
                    false => error,
                })?;
                if entry == Entry::LeftOut {
                    results.add(StateTransitionExecutionResult::NotExecuted(
                        NotExecutedReason::OrderCostsTooMuch,
                    ))?;
                    continue;
                }
            }
            // Before the state transition is executed, by a proposer and a validator alike
            // (see `random_draws`)
            let random_draws = if random_draw_work_limit.is_some() {
                let draws = self.random_draws_of(transition, Some(transaction), platform_version);
                draws.map_err(|error| match block.ordered {
                    Some(_) if error.is_local_failure() => run_ended(OrderedRunEnd::Failed(index)),
                    _ => error,
                })?
            } else {
                RandomDraws::default()
            };
            let draw_work_if_executed = random_draw_work.saturating_add(random_draws.work);
            if random_draw_work_limit.is_some_and(|limit| draw_work_if_executed > limit) {
                results.add(StateTransitionExecutionResult::NotExecuted(
                    NotExecutedReason::RandomDrawWork,
                ))?;
                continue;
            }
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
                    block.ordered.is_some(),
                    witness_budget_exceeded,
                    &mut rewinds,
                    block_info,
                    transaction,
                    platform_version,
                )
                .map_err(|error| match block.ordered {
                    Some(_) if error.is_local_failure() => run_ended(OrderedRunEnd::Failed(index)),
                    _ => error,
                })?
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
                        Some(transaction),
                    ),
                    DecodedStateTransition::Split(SplitStateTransition::V0(split)) => {
                        let input = match ExecutionInput::from_split_form(&split, platform_version)
                        {
                            Ok(input) => input,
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
                let mut settlement_failed = false;
                let mut local_failure = false;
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
                            tx,
                            &name,
                            validation_result,
                            block_info,
                            transaction,
                            &mut mints,
                            platform_version,
                        )
                        .unwrap_or_else(|error| {
                            settlement_failed = error.error.is_local_failure();
                            error_to_internal_error_execution_result(error)
                        })
                    })
                    .map_err(|error| StateTransitionAwareError {
                        error,
                        raw_state_transition: tx,
                        state_transition_name: Some(name.to_string()),
                    })
                    .unwrap_or_else(|error| {
                        local_failure = error.error.is_local_failure();
                        error_to_internal_error_execution_result(error)
                    });

                // The result of an order must not follow from what is wrong with one node.
                if block.ordered.is_some() && (local_failure || settlement_failed) {
                    return Err(run_ended(OrderedRunEnd::Failed(index)));
                }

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
            let code = match &result {
                StateTransitionExecutionResult::SuccessfulExecution { .. } => {
                    results.add_token_shielded_pools_touched(pools);
                    // Likewise only a successful execution creates a document
                    random_draw_work = draw_work_if_executed;
                    results.add_random_requests(random_draws.requests);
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
            #[cfg(test)]
            test_fault_injection::maybe_delay();
            let took = start.elapsed();
            state_transition_execution_histogram(took, &name, code);
            if let Some((room, _)) = &room {
                self.slow_runs.note(&name, room.last(), took);
            }
            results.add(result)?;
            if batch_trial && !proposing && !kept {
                break;
            }
        }
        if let Some(run) = block.ordered.filter(|_| has_run || is_over) {
            if (run.next)(block.txs.len()) == NextTransaction::Stop {
                return Err(run_ended(OrderedRunEnd::Stopped));
            }
        }
        results.set_credit_mints(mints);
        Ok(results)
    }
}

fn run_ended(end: OrderedRunEnd) -> Error {
    Error::Execution(ExecutionError::OrderedRunEnded(end))
}

fn error_to_internal_error_execution_result(
    error_with_st: StateTransitionAwareError,
) -> StateTransitionExecutionResult {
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
