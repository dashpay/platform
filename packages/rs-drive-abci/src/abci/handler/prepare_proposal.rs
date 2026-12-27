use crate::abci::app::{BlockExecutionApplication, PlatformApplication, TransactionalApplication};
use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0Setters, ProposerResults,
};
use crate::platform_types::block_execution_outcome;
use crate::platform_types::block_proposal::v0::BlockProposal;
use crate::platform_types::block_proposal::{OrderedRun, WITNESS_PART_BYTES};
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::{ChainLock, Network};
use dpp::state_transition::split_form::ENVELOPE_MARKER;
use dpp::version::TryIntoPlatformVersioned;
use prost::encoding::{encode_key, encode_varint, WireType};
use std::fmt::Display;
use tenderdash_abci::merkle::merkle_hash;
use tenderdash_abci::proto::abci as proto;
use tenderdash_abci::proto::abci::tx_record::TxAction;
use tenderdash_abci::proto::abci::{ExecTxResult, TxRecord};
use tenderdash_abci::proto::types::CoreChainLock;
use tenderdash_abci::proto::types::PartSetHeader;

/// Tenderdash builds this header only after PrepareProposal returns. Derive
/// it from the kept records for the proposer cache, including empty positions.
fn prepared_witness_header(records: &[TxRecord]) -> Option<PartSetHeader> {
    if !records.iter().any(|record| !record.witness.is_empty()) {
        return None;
    }
    let mut bytes = Vec::new();
    for record in records
        .iter()
        .filter(|r| matches!(r.action(), TxAction::Unmodified | TxAction::Added))
    {
        encode_key(1, WireType::LengthDelimited, &mut bytes);
        encode_varint(record.witness.len() as u64, &mut bytes);
        bytes.extend_from_slice(&record.witness);
    }
    let parts: Vec<_> = bytes.chunks(WITNESS_PART_BYTES).collect();
    Some(PartSetHeader {
        total: u32::try_from(parts.len()).ok()?,
        hash: merkle_hash(&parts).to_vec(),
    })
}

// A legacy decoder sees only transaction bytes. Exclude attempted pairings
// before it can execute a legacy transaction, preserving transaction order.
fn remove_inactive_witness_pairs(
    request: &mut proto::RequestPrepareProposal,
    platform_state: &PlatformState,
) -> Result<Vec<TxRecord>, Error> {
    let mut removed = Vec::new();
    if !request.witnesses.is_empty()
        && !platform_state
            .split_form_active_at_height(u64::try_from(request.height).unwrap_or_default())?
    {
        let mut witnesses = request.witnesses.drain(..);
        let mut kept = Vec::new();
        for tx in std::mem::take(&mut request.txs) {
            if witnesses.next().is_some_and(|w| !w.is_empty())
                || tx.first() == Some(&ENVELOPE_MARKER)
            {
                removed.push(TxRecord {
                    tx,
                    action: TxAction::Removed.into(),
                    witness: vec![],
                });
            } else {
                kept.push(tx);
            }
        }
        request.txs = kept;
    }
    Ok(removed)
}

pub fn prepare_proposal<'a, A, C>(
    app: &A,
    request: proto::RequestPrepareProposal,
) -> Result<proto::ResponsePrepareProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    build_block(app, request, Source::Mempool)
}

/// Builds the block of an order that a quorum decided before anybody ran it. It is what
/// [`prepare_proposal`] would propose with the order's transactions, so those that nobody pays for
/// are left out the same way. But nothing depends on this node: the chain lock is the order's own,
/// and no transaction is left for later because the time is up or for a setting.
///
/// Ends with [`ExecutionError::OrderedRunEnded`] when `run` calls it off, or when something around
/// this node fails.
pub fn complete_order<'a, A, C>(
    app: &A,
    request: proto::RequestPrepareProposal,
    core_chain_lock_update: Option<ChainLock>,
    run: OrderedRun<'_>,
) -> Result<proto::ResponsePrepareProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    // The run needs everything up to that height, and voters of the order may have been ahead.
    if let Some(chain_lock) = &core_chain_lock_update {
        let known = app.platform().core_rpc.submit_chain_lock(chain_lock)?;
        if known < chain_lock.block_height {
            return Err(core_is_behind(&known, chain_lock.block_height));
        }
    }
    build_block(app, request, Source::Order(core_chain_lock_update, run))
}

fn core_is_behind(known: &dyn Display, needed: u32) -> Error {
    let message = format!("Dash Core is behind the height {needed} of the order: {known}");
    AbciError::ChainLockedBlockNotKnownByCore(message).into()
}

/// Whether a transaction was refused because Dash Core does not know the block with its coins. It
/// says the same when it was restarted and is behind.
fn is_unknown_to_core(result: &StateTransitionExecutionResult) -> bool {
    let StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(error)) =
        result
    else {
        return false;
    };
    match error {
        BasicError::IdentityAssetLockTransactionIsNotFoundError(_) => true,
        BasicError::InvalidAssetLockProofTransactionHeightError(error) => {
            error.transaction_height().is_none()
        }
        _ => false,
    }
}

/// Where the transactions of a block come from that is being built.
enum Source<'r> {
    /// This node picks some of those that wait, with the newest chain lock of its Dash Core.
    Mempool,
    /// A quorum decided on them, together with a chain lock.
    Order(Option<ChainLock>, OrderedRun<'r>),
}

fn build_block<'a, A, C>(
    app: &A,
    mut request: proto::RequestPrepareProposal,
    source: Source<'_>,
) -> Result<proto::ResponsePrepareProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    let timer = crate::metrics::abci_request_duration("prepare_proposal");

    // We should get the latest CoreChainLock from core
    // It is possible that we will not get a chain lock from core, in this case, just don't
    // propose one
    // This is done before all else

    let platform_state = app.platform().state.load();

    // Verify that Platform State corresponds to Drive committed state
    let platform_state_app_hash = platform_state
        .last_committed_block_app_hash()
        .unwrap_or_default();

    let grove_version = &platform_state
        .current_platform_version()?
        .drive
        .grove_version;

    let drive_storage_root_hash = app
        .platform()
        .drive
        .grove
        .root_hash(None, grove_version)
        .unwrap()?;

    // We had a sequence of errors on the mainnet started since block 32326.
    // We got RocksDB's "transaction is busy" error because of a bug (https://github.com/dashpay/platform/pull/2309).
    // Due to another bug in Tenderdash (https://github.com/dashpay/tenderdash/pull/966),
    // validators just proceeded to the next block partially committing the state and updating the cache.
    // Full nodes are stuck and proceeded after re-sync.
    // For the mainnet chain, we enable these fixes at the block when we consider the state is consistent.
    let config = &app.platform().config;

    #[allow(clippy::collapsible_if)]
    if !(config.network == Network::Mainnet
        && config.abci.chain_id == "evo1"
        && request.height < 33000)
    {
        // App hash in memory must be equal to app hash on disk
        if drive_storage_root_hash != platform_state_app_hash {
            // We panic because we can't recover from this situation.
            // Better to restart the Drive, so we might self-heal the node
            // reloading state form the disk
            panic!(
                "drive and platform state app hash mismatch (prepare proposal): drive_storage_root_hash: {:?}, platform_state_app_hash: {:?}",
                drive_storage_root_hash, platform_state_app_hash
            );
        }
    }

    let last_committed_core_height = platform_state.last_committed_core_height();

    let starting_platform_version = platform_state.current_platform_version()?;

    let (core_chain_lock_update, ordered) = match source {
        Source::Order(chain_lock, run) => (chain_lock, Some(run)),
        Source::Mempool => {
            let latest = app.platform().core_rpc.get_best_chain_lock().ok();
            let is_news = |chain_lock: &ChainLock| {
                platform_state.last_committed_block_info().is_none()
                    || chain_lock.block_height > last_committed_core_height
            };
            (latest.filter(is_news), None)
        }
    };

    if !request.witnesses.is_empty() && request.witnesses.len() != request.txs.len() {
        return Err(
            AbciError::BadRequest("witness list is not aligned with transactions".into()).into(),
        );
    }

    // Filter out transactions exceeding max_block_size
    let mut transactions_exceeding_max_block_size = Vec::new();
    {
        let mut total_transactions_size = 0;
        let mut index_to_remove_at = None;
        for (i, raw_transaction) in request.txs.iter().enumerate() {
            total_transactions_size += raw_transaction.len();

            if total_transactions_size as i64 > request.max_tx_bytes {
                index_to_remove_at = Some(i);
                break;
            }
        }

        if let Some(index_to_remove_at) = index_to_remove_at {
            transactions_exceeding_max_block_size.extend(request.txs.drain(index_to_remove_at..));
            request.witnesses.truncate(index_to_remove_at);
        }
    }

    let removed = remove_inactive_witness_pairs(&mut request, &platform_state)?;
    let mut block_proposal: BlockProposal = (&request).try_into()?;
    let is_ordered = ordered.is_some();
    block_proposal.raw_state_transitions.ordered = ordered;

    if let Some(core_chain_lock_update) = core_chain_lock_update.as_ref() {
        // We can't add this, as it slows down CI way too much
        // todo: find a way to re-enable this without destroying CI
        tracing::debug!(
            "propose chain lock update to height {} at block {}",
            core_chain_lock_update.block_height,
            request.height
        );
        block_proposal.core_chain_locked_height = core_chain_lock_update.block_height;
    } else {
        block_proposal.core_chain_locked_height = last_committed_core_height;
    }

    let core_height = block_proposal.core_chain_locked_height;

    // Replacing or rewinding the transaction invalidates any prior verdict,
    // including when the new preparation fails before installing its result.
    app.block_execution_context()
        .write()
        .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block execution context"))?
        .take();

    // Prepare transaction
    let transaction_guard = if request.height == app.platform().config.abci.genesis_height as i64 {
        // special logic on init chain
        let transaction_guard = app
            .transaction()
            .read()
            .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block transaction"))?;
        if transaction_guard.is_none() {
            Err(Error::Abci(AbciError::BadRequest("received a prepare proposal request for the genesis height before an init chain request".to_string())))?;
        };
        tracing::debug!(
            "rolling back to savepoint to process genesis proposal for round: {}",
            request.round,
        );
        if let Some(tx) = transaction_guard.as_ref() {
            tx.rollback_to_savepoint()
                .map_err(drive::grovedb::error::Error::StorageError)?;
            tx.set_savepoint();
        }
        transaction_guard
    } else {
        app.start_transaction();
        app.transaction()
            .read()
            .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block transaction"))?
    };

    let transaction = transaction_guard
        .as_ref()
        .ok_or(ExecutionError::NotInTransaction(
            "transaction must be started",
        ))?;

    // Taken from the proposal execution is about to consume: process proposal needs them to
    // tell this block apart from a competing one at the same height and round, and nothing else
    // in the block execution context retains them.
    let proposed_app_version = block_proposal.proposed_app_version;
    let validator_set_quorum_hash = block_proposal.validator_set_quorum_hash;
    let last_block_seed = block_proposal.last_block_seed;

    // Running the proposal executes all the state transitions for the block
    let mut run_result = app.platform().run_block_proposal(
        block_proposal,
        true,
        &platform_state,
        transaction,
        Some(&timer),
    )?;

    if !run_result.is_valid() {
        // This is a system error, because we are proposing
        return Err(run_result.errors.remove(0));
    }

    let block_execution_outcome::v0::BlockExecutionOutcome {
        app_hash,
        state_transitions_result,
        validator_set_update,
        seed_required,
        platform_version,
        mut block_execution_context,
    } = run_result.into_data().map_err(Error::Protocol)?;

    // We need to let Tenderdash know about the transactions we should remove from execution
    let valid_tx_count = state_transitions_result.valid_count();
    let failed_tx_count = state_transitions_result.failed_count();
    let mut delayed_tx_count = transactions_exceeding_max_block_size.len();
    let invalid_paid_tx_count = state_transitions_result.invalid_paid_count();
    let invalid_unpaid_tx_count = state_transitions_result.invalid_unpaid_count();

    #[cfg(any(test, feature = "mocks"))]
    let archive_fees = state_transitions_result.aggregated_fees().archive_fee;
    let storage_fees = state_transitions_result.aggregated_fees().storage_fee;
    let processing_fees = state_transitions_result.aggregated_fees().processing_fee;

    let mut tx_results = Vec::new();
    let mut tx_records = Vec::new();

    let execution_results = state_transitions_result.into_execution_results();
    // sanity check
    if execution_results.len() != request.txs.len() {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "Size of execution results must match number of transactions in request",
        )));
    }
    if is_ordered && execution_results.iter().any(is_unknown_to_core) {
        // The others would keep a transaction that this node leaves out.
        if let Err(error) = app.platform().core_rpc.get_block_hash(core_height) {
            return Err(core_is_behind(&error, core_height));
        }
    }
    let mut witnesses = request.witnesses.into_iter();
    for (state_transition_execution_result, raw_state_transition) in
        execution_results.into_iter().zip(request.txs)
    {
        let tx_action = match &state_transition_execution_result {
            StateTransitionExecutionResult::SuccessfulExecution { .. } => TxAction::Unmodified,
            // We have identity to pay for the state transition, so we keep it in the block
            StateTransitionExecutionResult::PaidConsensusError { .. } => TxAction::Unmodified,
            // We don't have any associated identity to pay for the state transition,
            // so we remove it from the block to prevent spam attacks.
            // Such state transitions must be invalidated by check tx, but they might
            // still be added to mempool due to inconsistency between check tx and tx processing
            // (fees calculation) or malicious proposer.
            StateTransitionExecutionResult::UnpaidConsensusError(consensus_error) => {
                tracing::trace!(
                    "UnpaidConsensusError at height {}, round {}: {:?}",
                    request.height,
                    request.round,
                    consensus_error
                );
                TxAction::Removed
            }
            // We shouldn't include in the block any state transitions that produced an internal error
            // during execution
            StateTransitionExecutionResult::InternalError(error_message) => {
                tracing::debug!(
                    "InternalError at height {}, round {}: {}",
                    request.height,
                    request.round,
                    error_message
                );
                TxAction::Removed
            }
            // The proposal reached its time, sidecar, rewind or random draw limit.
            StateTransitionExecutionResult::NotExecuted(..) => {
                delayed_tx_count += 1;
                TxAction::Delayed
            }
        };

        let tx_result: Option<ExecTxResult> =
            state_transition_execution_result.try_into_platform_versioned(platform_version)?;

        if let Some(result) = tx_result {
            if tx_action != TxAction::Removed {
                tx_results.push(result);
            }
        }

        let witness = witnesses.next().unwrap_or_default();
        tx_records.push(TxRecord {
            witness: if tx_action == TxAction::Unmodified {
                witness
            } else {
                vec![]
            },
            action: tx_action.into(),
            tx: raw_state_transition,
        });
    }

    tx_records.extend(removed);
    // Add up exceeding transactions to the response
    tx_records.extend(
        transactions_exceeding_max_block_size
            .into_iter()
            .map(|tx| TxRecord {
                witness: vec![],
                action: TxAction::Delayed as i32,
                tx,
            }),
    );

    let response = proto::ResponsePrepareProposal {
        tx_results,
        app_hash: app_hash.to_vec(),
        tx_records,
        core_chain_lock_update: core_chain_lock_update.map(|chain_lock| CoreChainLock {
            core_block_hash: chain_lock.block_hash.to_byte_array().to_vec(),
            core_block_height: chain_lock.block_height,
            signature: chain_lock.signature.to_bytes().to_vec(),
        }),
        validator_set_update,
        consensus_param_updates: app.platform().consensus_params_update(
            starting_platform_version,
            &mut block_execution_context,
            transaction,
            platform_version,
        )?,
        app_version: platform_version.protocol_version as u64,
        seed_required,
    };

    block_execution_context.set_proposer_results(Some(ProposerResults {
        #[cfg(any(test, feature = "mocks"))]
        archive_fees,
        witness_part_set_header: prepared_witness_header(&response.tx_records),
        witnesses_omitted: false,
        response: response.clone(),
        proposed_app_version,
        validator_set_quorum_hash,
        last_block_seed,
    }));

    app.block_execution_context()
        .write()
        .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block execution context"))?
        .replace(block_execution_context);

    let elapsed_time_ms = timer.elapsed().as_millis();

    tracing::info!(
        invalid_paid_tx_count,
        invalid_unpaid_tx_count,
        valid_tx_count,
        delayed_tx_count,
        failed_tx_count,
        storage_fees,
        processing_fees,
        "Prepared proposal with {} transition{} for height: {}, round: {} in {} ms",
        valid_tx_count + invalid_paid_tx_count,
        if valid_tx_count + invalid_paid_tx_count > 0 {
            "s"
        } else {
            ""
        },
        request.height,
        request.round,
        elapsed_time_ms,
    );

    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;
    use tenderdash_abci::proto::types::WitnessData;

    #[test]
    fn should_prepare_proposal_header_over_only_the_kept_positions_across_parts() {
        let record = |action: TxAction, witness| TxRecord {
            action: action.into(),
            witness,
            ..Default::default()
        };
        let first = vec![1; WITNESS_PART_BYTES / 2];
        let second = vec![2; WITNESS_PART_BYTES / 2];
        let records = [
            record(TxAction::Unmodified, first.clone()),
            record(TxAction::Removed, vec![]),
            record(TxAction::Unmodified, vec![]),
            record(TxAction::Delayed, vec![]),
            record(TxAction::Unmodified, second.clone()),
        ];
        let encoded = WitnessData {
            witnesses: vec![first, vec![], second],
        }
        .encode_to_vec();
        let (left, right) = encoded.split_at(WITNESS_PART_BYTES);
        assert_eq!(
            prepared_witness_header(&records),
            Some(PartSetHeader {
                total: 2,
                hash: merkle_hash(&[left, right]).to_vec(),
            })
        );
        assert_eq!(prepared_witness_header(&records[1..4]), None);
    }
}
