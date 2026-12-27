use crate::abci::app::{BlockExecutionApplication, PlatformApplication, TransactionalApplication};
use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0Getters, BlockExecutionContextV0MutableGetters,
    BlockExecutionContextV0Setters, ProposerResults,
};
use crate::execution::types::block_state_info::v0::{
    BlockStateInfoV0Getters, BlockStateInfoV0Setters,
};
use crate::execution::types::block_state_info::BlockStateInfo;
use crate::metrics::{abci_request_duration, HistogramTiming};
use crate::platform_types::block_execution_outcome;
use crate::platform_types::block_proposal::v0::BlockProposal;
use crate::platform_types::block_proposal::OrderedRun;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::Network;
use dpp::state_transition::split_form::ENVELOPE_MARKER;
use dpp::version::TryIntoPlatformVersioned;
use tenderdash_abci::proto::abci as proto;
use tenderdash_abci::proto::abci::tx_record::TxAction;
use tenderdash_abci::proto::ToMillis;

/// Returns the first difference between this request and the inputs of a
/// prepared proposal or a cached `ProcessProposal` verdict, or `None` if they match.
///
/// The caller checks the round and any known block hash. Tenderdash assigns
/// the hash after `PrepareProposal` returns, and the hash does not identify the
/// sidecar. Both cache paths therefore compare execution inputs, witness mode,
/// part-set header and the ordered transaction and witness bytes.
fn prepared_proposal_difference(
    block_state_info: &BlockStateInfo,
    proposer_results: &ProposerResults,
    request: &proto::RequestProcessProposal,
) -> Option<&'static str> {
    if u64::try_from(request.height).ok() != Some(block_state_info.height()) {
        return Some("height");
    }

    let request_block_time_ms = request.time.as_ref().and_then(|time| time.to_millis().ok());
    if request_block_time_ms != Some(block_state_info.block_time_ms()) {
        return Some("block time");
    }

    if request.proposer_pro_tx_hash != block_state_info.proposer_pro_tx_hash() {
        return Some("proposer pro tx hash");
    }

    if request.core_chain_locked_height != block_state_info.core_chain_locked_height() {
        return Some("core chain locked height");
    }

    if request.core_chain_lock_update != proposer_results.response.core_chain_lock_update {
        return Some("core chain lock update");
    }

    if request.proposed_app_version != proposer_results.proposed_app_version {
        return Some("proposed app version");
    }

    if request.quorum_hash != proposer_results.validator_set_quorum_hash {
        return Some("validator set quorum hash");
    }

    if request.last_block_seed.as_slice()
        != proposer_results
            .last_block_seed
            .as_ref()
            .map_or(&[][..], |seed| &seed[..])
    {
        return Some("last block seed");
    }

    if request.version.as_ref().map(|version| version.app)
        != Some(proposer_results.response.app_version)
    {
        return Some("consensus app version");
    }

    // The block hash does not commit to the sidecar. Even a known hash
    // must not reuse a verdict obtained without the witnesses or for another
    // part set. Prepared records retain the exact authorized bytes in order.
    if request.witnesses_omitted != proposer_results.witnesses_omitted {
        return Some("witness mode");
    }
    if request.witness_part_set_header != proposer_results.witness_part_set_header {
        return Some("witness part set header");
    }
    let kept = proposer_results
        .response
        .tx_records
        .iter()
        .filter(|record| matches!(record.action(), TxAction::Unmodified | TxAction::Added));
    if !kept.clone().map(|r| &r.tx).eq(request.txs.iter()) {
        return Some("transactions");
    }
    if request.witnesses.is_empty() {
        if kept.clone().any(|r| !r.witness.is_empty()) {
            return Some("missing witnesses");
        }
    } else if request.witnesses_omitted || !kept.map(|r| &r.witness).eq(request.witnesses.iter()) {
        return Some("witnesses");
    }

    None
}

pub fn process_proposal<'a, A, C>(
    app: &A,
    request: proto::RequestProcessProposal,
) -> Result<proto::ResponseProcessProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    run_proposal(app, request, None)
}

/// Runs a block that others built from its order, as [`process_proposal`] does. Ends with
/// [`ExecutionError::OrderedRunEnded`] when `run` calls it off, or when something around this node
/// fails, which says nothing about the block.
pub fn check_ordered_block<'a, A, C>(
    app: &A,
    request: proto::RequestProcessProposal,
    run: OrderedRun<'_>,
) -> Result<proto::ResponseProcessProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    run_proposal(app, request, Some(run))
}

/// Has the block that ran last count for a round, in which it is voted on or decided, and with the
/// hash that it got after it was built.
pub fn adopt_block<A>(app: &A, request: &proto::RequestProcessProposal) -> Result<(), Error>
where
    A: BlockExecutionApplication,
{
    {
        let mut guard = app.block_execution_context().write().map_err(|_| {
            ExecutionError::CorruptedCodeExecution("poisoned block execution context")
        })?;
        let context = guard
            .as_mut()
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "no block ran that a round could take up",
            ))?;
        let info = context.block_state_info();
        let is_same = match (info.block_hash(), context.proposer_results()) {
            (Some(hash), _) => {
                info.height() == request.height as u64 && hash.as_slice() == request.hash
            }
            (None, Some(built)) => prepared_proposal_difference(info, built, request).is_none(),
            (None, None) => false,
        };
        if !is_same {
            return Err(AbciError::BadRequest(
                "the block to take up is not the one that ran last".to_string(),
            )
            .into());
        }
        let hash =
            request.hash.as_slice().try_into().map_err(|_| {
                AbciError::BadRequestDataSize("block hash is not 32 bytes".to_string())
            })?;
        let info = context.block_state_info_mut();
        info.set_block_hash(Some(hash));
        info.set_round(request.round as u32);
    }
    keep_withdrawals_of_accepted_proposal(app)
}

fn run_proposal<'a, A, C>(
    app: &A,
    request: proto::RequestProcessProposal,
    run: Option<OrderedRun<'_>>,
) -> Result<proto::ResponseProcessProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    // Only a committed block with a sidecar can arrive as omitted on
    // the wire. FinalizeBlock calls execute_proposal directly, including
    // for legacy-only blocks whose sidecar header is absent.
    if request.witnesses_omitted
        && (!request.witnesses.is_empty()
            || request.witness_part_set_header.is_none()
            || !request
                .txs
                .iter()
                .any(|tx| tx.first() == Some(&ENVELOPE_MARKER)))
    {
        return Ok(proto::ResponseProcessProposal {
            status: proto::response_process_proposal::ProposalStatus::Reject.into(),
            app_hash: vec![0; 32],
            ..Default::default()
        });
    }
    let response = execute_proposal(app, request, run)?;

    if response.status == proto::response_process_proposal::ProposalStatus::Accept as i32 {
        keep_withdrawals_of_accepted_proposal(app)?;
    }

    Ok(response)
}

/// Keeps the vote extensions validators precommitting the proposal just accepted sign for its
/// unsigned withdrawal transactions. A later round replaces the block execution context, and
/// votes of this round can still arrive after that.
fn keep_withdrawals_of_accepted_proposal<A>(app: &A) -> Result<(), Error>
where
    A: BlockExecutionApplication,
{
    let block_execution_context_guard = app
        .block_execution_context()
        .read()
        .expect("poisoned only after a panic, which stops the node");
    let block_execution_context =
        block_execution_context_guard
            .as_ref()
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "an accepted proposal must leave a block execution context",
            )))?;

    let block_state_info = block_execution_context.block_state_info();
    let block_hash = block_state_info.block_hash().ok_or(Error::Execution(
        ExecutionError::CorruptedCodeExecution("an accepted proposal must have a block hash"),
    ))?;

    app.unsigned_withdrawal_txs_by_round()
        .write()
        .expect("poisoned only after a panic, which stops the node")
        .insert(
            block_state_info.height(),
            block_state_info.round(),
            block_hash,
            block_execution_context
                .unsigned_withdrawal_transactions()
                .try_into()?,
        );

    Ok(())
}

/// Executes the proposal `request` describes, unless the block execution context already holds
/// its result, and leaves the block execution context and the transaction of an accepted proposal
/// for `finalize_block`. `finalize_block` also calls it to execute a committed block again.
pub(super) fn execute_proposal<'a, A, C>(
    app: &A,
    request: proto::RequestProcessProposal,
    run: Option<OrderedRun<'_>>,
) -> Result<proto::ResponseProcessProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    let timer = abci_request_duration("process_proposal");

    {
        let mut guard = app.block_execution_context().write().map_err(|_| {
            ExecutionError::CorruptedCodeExecution("poisoned block execution context")
        })?;
        if let Some(context) = guard.as_mut() {
            let info = context.block_state_info();
            let hash = info.block_hash();
            // Before Tenderdash computes a hash only the execution inputs
            // identify our proposal. Once known, the hash must match too.
            if info.round() == request.round as u32
                && hash.is_none_or(|hash| hash.as_slice() == request.hash)
            {
                if let Some(cached) = context.proposer_results() {
                    if let Some(difference) = prepared_proposal_difference(info, cached, &request) {
                        tracing::debug!(difference, "discarding mismatched cached proposal");
                    } else {
                        let response = proto::ResponseProcessProposal {
                            status: proto::response_process_proposal::ProposalStatus::Accept.into(),
                            app_hash: cached.response.app_hash.clone(),
                            tx_results: cached.response.tx_results.clone(),
                            consensus_param_updates: cached
                                .response
                                .consensus_param_updates
                                .clone(),
                            validator_set_update: cached.response.validator_set_update.clone(),
                            events: Vec::new(),
                            seed_required: cached.response.seed_required,
                        };
                        if hash.is_none() {
                            context.block_state_info_mut().set_block_hash(Some(
                                request.hash.as_slice().try_into().map_err(|_| {
                                    AbciError::BadRequestDataSize(
                                        "block hash is not 32 bytes in process proposal".into(),
                                    )
                                })?,
                            ));
                        }
                        return Ok(response);
                    }
                } else if hash.is_none() {
                    return Err(AbciError::BadRequest(
                        "received a process proposal request twice".into(),
                    )
                    .into());
                }
            }
        }
        // A new transaction replaces the old one. Even if execution rejects
        // this block, no verdict or context for that transaction may survive.
        guard.take();
    }

    let genesis = request.height == app.platform().config.abci.genesis_height as i64;
    let result = execute_uncached_proposal(app, request, run, &timer);
    if !matches!(&result, Ok(response) if response.status() == proto::response_process_proposal::ProposalStatus::Accept)
    {
        // InitChain owns the genesis transaction and rewinds it on each round.
        if !genesis {
            app.transaction()
                .write()
                .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block transaction"))?
                .take();
        }
        app.platform()
            .clear_drive_block_cache(app.platform().state.load().current_platform_version()?)?;
    }
    result
}

fn execute_uncached_proposal<'a, A, C>(
    app: &A,
    request: proto::RequestProcessProposal,
    run: Option<OrderedRun<'_>>,
    timer: &HistogramTiming,
) -> Result<proto::ResponseProcessProposal, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    // Get transaction
    let transaction_guard = if request.height == app.platform().config.abci.genesis_height as i64 {
        // special logic on init chain
        let transaction_guard = app
            .transaction()
            .read()
            .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block transaction"))?;
        if transaction_guard.is_none() {
            Err(Error::Abci(AbciError::BadRequest("received a process proposal request for the genesis height before an init chain request".to_string())))?;
        }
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
    if !(app.platform().config.network == Network::Mainnet
        && config.abci.chain_id == "evo1"
        && request.height < 33000)
    {
        // App hash in memory must be equal to app hash on disk
        if drive_storage_root_hash != platform_state_app_hash {
            // We panic because we can't recover from this situation.
            // Better to restart the Drive, so we might self-heal the node
            // reloading state form the disk
            panic!(
                "drive and platform state app hash mismatch (process proposal): drive_storage_root_hash: {:?}, platform_state_app_hash: {:?}",
                drive_storage_root_hash, platform_state_app_hash
            );
        }
    }

    let starting_platform_version = platform_state.current_platform_version()?;

    let mut block_proposal: BlockProposal = (&request).try_into()?;
    block_proposal.raw_state_transitions.ordered = run;

    // Running the proposal executes all the state transitions for the block
    let run_result = app.platform().run_block_proposal(
        block_proposal,
        false,
        &platform_state,
        transaction,
        None,
    )?;

    if !run_result.is_valid() {
        // This was an error running this proposal, tell tenderdash that the block isn't valid
        let response = proto::ResponseProcessProposal {
            status: proto::response_process_proposal::ProposalStatus::Reject.into(),
            app_hash: [0; 32].to_vec(), // we must send 32 bytes
            ..Default::default()
        };

        tracing::warn!(
            errors = ?run_result.errors,
            "Rejected invalid proposal for height: {}, round: {}",
            request.height,
            request.round,
        );

        return Ok(response);
    }

    let block_execution_outcome::v0::BlockExecutionOutcome {
        app_hash,
        state_transitions_result: state_transition_results,
        validator_set_update,
        seed_required,
        platform_version,
        mut block_execution_context,
    } = run_result.into_data().map_err(Error::Protocol)?;

    let consensus_param_updates = app.platform().consensus_params_update(
        starting_platform_version,
        &mut block_execution_context,
        transaction,
        platform_version,
    )?;

    let invalid_tx_count = state_transition_results.invalid_paid_count();
    let valid_tx_count = state_transition_results.valid_count();
    let failed_tx_count = state_transition_results.failed_count();
    let invalid_unpaid_tx_count = state_transition_results.invalid_unpaid_count();
    let unexpected_execution_results = failed_tx_count + invalid_unpaid_tx_count;

    #[cfg(any(test, feature = "mocks"))]
    let archive_fees = state_transition_results.aggregated_fees().archive_fee;
    let storage_fees = state_transition_results.aggregated_fees().storage_fee;
    let processing_fees = state_transition_results.aggregated_fees().processing_fee;

    // Reject block if proposal contains failed or unpaid state transitions
    if unexpected_execution_results > 0 {
        let response = proto::ResponseProcessProposal {
            app_hash: app_hash.to_vec(),
            status: proto::response_process_proposal::ProposalStatus::Reject.into(),
            ..Default::default()
        };

        let elapsed_time_ms = timer.elapsed().as_millis();

        tracing::warn!(
            invalid_tx_count,
            valid_tx_count,
            failed_tx_count,
            invalid_unpaid_tx_count,
            elapsed_time_ms,
            "Rejected invalid proposal for height: {}, round: {} due to {} unexpected state transition execution result(s)",
            request.height,
            request.round,
            unexpected_execution_results
        );

        return Ok(response);
    }

    let tx_results = state_transition_results
        .into_execution_results()
        .into_iter()
        // To prevent spam attacks we add to the block state transitions covered with fees only
        .filter(|execution_result| {
            matches!(
                execution_result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
                    | StateTransitionExecutionResult::PaidConsensusError { .. }
            )
        })
        .filter_map(|execution_result| {
            execution_result
                .try_into_platform_versioned(platform_version)
                .transpose()
        })
        .collect::<Result<_, _>>()?;

    let response = proto::ResponseProcessProposal {
        app_hash: app_hash.to_vec(),
        tx_results,
        status: proto::response_process_proposal::ProposalStatus::Accept.into(),
        validator_set_update,
        consensus_param_updates,
        events: Vec::new(),
        seed_required,
    };

    // Cache accepted sidecar verdicts. A validator re-executes a block
    // without a sidecar on a repeat request unless it prepared the block.
    if request.witness_part_set_header.is_some()
        && platform_state
            .split_form_active_at_height(block_execution_context.block_state_info().height())?
    {
        let last_block_seed = request.last_block_seed.as_slice().try_into().ok();
        let mut witnesses = request.witnesses.into_iter();
        block_execution_context.set_proposer_results(Some(ProposerResults {
            #[cfg(any(test, feature = "mocks"))]
            archive_fees,
            proposed_app_version: request.proposed_app_version,
            validator_set_quorum_hash: request.quorum_hash.as_slice().try_into().map_err(|_| {
                AbciError::BadRequestDataSize("invalid proposal quorum hash".into())
            })?,
            witnesses_omitted: request.witnesses_omitted,
            witness_part_set_header: request.witness_part_set_header,
            response: proto::ResponsePrepareProposal {
                app_hash: response.app_hash.clone(),
                app_version: platform_version.protocol_version.into(),
                tx_results: response.tx_results.clone(),
                tx_records: request
                    .txs
                    .into_iter()
                    .map(|tx| proto::TxRecord {
                        tx,
                        witness: witnesses.next().unwrap_or_default(),
                        action: TxAction::Unmodified.into(),
                    })
                    .collect(),
                consensus_param_updates: response.consensus_param_updates.clone(),
                core_chain_lock_update: request.core_chain_lock_update,
                validator_set_update: response.validator_set_update.clone(),
                seed_required,
            },
            last_block_seed,
        }));
    }
    app.block_execution_context()
        .write()
        .map_err(|_| ExecutionError::CorruptedCodeExecution("poisoned block execution context"))?
        .replace(block_execution_context);

    let elapsed_time_ms = timer.elapsed().as_millis();

    tracing::info!(
        invalid_tx_count,
        valid_tx_count,
        elapsed_time_ms,
        storage_fees,
        processing_fees,
        "Processed proposal with {} transactions for height: {}, round: {} in {} ms",
        valid_tx_count + invalid_tx_count,
        request.height,
        request.round,
        elapsed_time_ms,
    );

    Ok(response)
}
