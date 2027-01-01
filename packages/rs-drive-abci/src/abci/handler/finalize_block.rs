use super::process_proposal::execute_proposal;
use crate::abci::app::{BlockExecutionApplication, PlatformApplication, TransactionalApplication};
use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0Getters;
use crate::execution::types::block_state_info::v0::BlockStateInfoV0Methods;
use crate::metrics;
#[cfg(debug_assertions)]
use crate::perf::{self, PhaseTimer};
use crate::platform_types::cleaned_abci_messages::finalized_block_cleaned_request::v0::FinalizeBlockCleanedRequest;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore::Network;
use dpp::util::hash::hash_single;
use drive::drive::document::time_range_ttl_windows::CleanedUpTrees;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tenderdash_abci::proto::abci as proto;

/// Executes the block being finalized the way `ProcessProposal` executes a proposal, when the
/// block execution context this node holds is not that block's. Returns whether it had to.
///
/// Tenderdash asks for a block to be processed again before committing it only when the round
/// state it kept is not that block's, and a proposal this node refused does not replace that
/// round state. The refused proposal of a later round has nevertheless replaced the transaction
/// of the block accepted in an earlier round, dropped or replaced its block execution context and
/// cleared the drive block caches its execution filled, so none of what finalizing that block
/// reads is left. Executing the block again rebuilds all of it on the path `ProcessProposal`
/// takes, from the request Tenderdash would have sent, so this node then holds what a node that
/// processed the block right before its commit holds. The app hash the execution gives is still
/// checked against the one in the block header before anything is committed.
fn execute_block_unless_current<'a, A, C>(
    app: &A,
    request: &proto::RequestFinalizeBlock,
) -> Result<bool, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    let height = u64::try_from(request.height).map_err(|_| {
        AbciError::BadRequest("height is negative in finalize block request".to_string())
    })?;
    let round = u32::try_from(request.round).map_err(|_| {
        AbciError::BadRequest("round is negative in finalize block request".to_string())
    })?;

    {
        let block_execution_context_guard = app
            .block_execution_context()
            .read()
            .expect("poisoned only after a panic, which stops the node");
        if let Some(block_execution_context) = block_execution_context_guard.as_ref() {
            if block_execution_context
                .block_state_info()
                .matches_current_block(height, round, request.hash.clone())?
            {
                return Ok(false);
            }
        }
    }

    tracing::warn!(
        method = "finalize_block",
        height,
        round,
        block_hash = hex::encode(&request.hash),
        "the block execution context is not the one of the block being finalized; executing the block again before finalizing it",
    );

    let response = execute_proposal(app, process_proposal_request(request)?, None)?;

    if response.status != proto::response_process_proposal::ProposalStatus::Accept as i32 {
        return Err(AbciError::WrongFinalizeBlockReceived(format!(
            "the block being finalized at height {} round {}, block hash {}, is not valid on this node",
            height,
            round,
            hex::encode(&request.hash),
        ))
        .into());
    }

    Ok(true)
}

/// The `ProcessProposal` request for the block `request` finalizes, with the fields Tenderdash
/// fills when it processes a block before committing it: the block's own, the commit round, and
/// the quorum hash of the validator set that signed the commit. `proposed_last_commit` is left
/// out, since a block proposal does not read it.
fn process_proposal_request(
    request: &proto::RequestFinalizeBlock,
) -> Result<proto::RequestProcessProposal, Error> {
    let block = request.block.as_ref().ok_or_else(|| {
        AbciError::BadRequest("finalize block is missing actual block".to_string())
    })?;
    let header = block.header.as_ref().ok_or_else(|| {
        AbciError::BadRequest("finalize block is missing the block header".to_string())
    })?;
    let commit = request
        .commit
        .as_ref()
        .ok_or_else(|| AbciError::BadRequest("finalize block is missing commit".to_string()))?;

    Ok(proto::RequestProcessProposal {
        witnesses: vec![],
        // A finalized block never comes with a sidecar. Legacy signatures are
        // in the transaction itself and still go through the legacy processor.
        witnesses_omitted: true,
        witness_part_set_header: block.witness_part_set_header.clone(),
        txs: block
            .data
            .as_ref()
            .map(|data| data.txs.clone())
            .unwrap_or_default(),
        proposed_last_commit: None,
        misbehavior: request.misbehavior.clone(),
        hash: request.hash.clone(),
        height: header.height,
        round: request.round,
        time: header.time,
        next_validators_hash: header.next_validators_hash.clone(),
        core_chain_locked_height: header.core_chain_locked_height,
        core_chain_lock_update: block.core_chain_lock.clone(),
        proposer_pro_tx_hash: header.proposer_pro_tx_hash.clone(),
        proposed_app_version: header.proposed_app_version,
        version: header.version,
        quorum_hash: commit.quorum_hash.clone(),
        last_block_seed: block
            .last_block_seed
            .as_ref()
            .map(|seed| seed.signature.clone())
            .unwrap_or_default(),
    })
}

pub fn finalize_block<'a, A, C>(
    app: &A,
    request: proto::RequestFinalizeBlock,
) -> Result<proto::ResponseFinalizeBlock, Error>
where
    A: PlatformApplication<C> + TransactionalApplication<'a> + BlockExecutionApplication,
    C: CoreRPCLike,
{
    let _timer = crate::metrics::abci_request_duration("finalize_block");
    #[cfg(debug_assertions)]
    let mut phases = PhaseTimer::new("finalize_block");

    // Before the transaction is read: executing the block replaces it
    #[cfg_attr(not(debug_assertions), allow(unused_variables))]
    let executed_again = execute_block_unless_current(app, &request)?;

    #[cfg(debug_assertions)]
    phases.end_phase_if(executed_again, "execute_block_again");

    let transaction_guard = app
        .transaction()
        .read()
        .expect("poisoned only after a panic, which stops the node");
    let transaction =
        transaction_guard
            .as_ref()
            .ok_or(Error::Execution(ExecutionError::NotInTransaction(
                "trying to finalize block without a current transaction",
            )))?;

    // Get current block platform version
    let block_execution_context = app
        .block_execution_context()
        .write()
        .expect("poisoned only after a panic, which stops the node")
        .take()
        .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "block execution context must be set in block begin handler for finalize block",
        )))?;

    let platform_version = block_execution_context
        .block_platform_state()
        .current_platform_version()?;

    let request_finalize_block: FinalizeBlockCleanedRequest = request.try_into()?;

    let block_height = request_finalize_block.height;

    #[cfg(debug_assertions)]
    phases.end_phase("setup");

    // The proofs of the state before this block, for the state transitions in it that a
    // client registered to have proved. This has to come before `finalize_block_proposal`,
    // which makes the platform state this block's, and before the commit: until then the
    // committed state and the platform state are both the previous block's.
    let state_transition_proofs_before_block = app
        .platform()
        .prove_registered_state_transitions_before_block(&request_finalize_block.block.data.txs);

    // Sampled on the blocks that had something to prove only, as is the proving after the
    // commit below
    #[cfg(debug_assertions)]
    let proves_registered_state_transitions = !state_transition_proofs_before_block.is_empty();
    #[cfg(debug_assertions)]
    phases.end_phase_if(
        proves_registered_state_transitions,
        "prove_registered_state_transitions_before_block",
    );

    let transactions = &request_finalize_block.block.data.txs;
    let ran: Vec<_> = transactions.iter().map(hash_single).collect();

    let block_finalization_outcome = app.platform().finalize_block_proposal(
        request_finalize_block,
        block_execution_context,
        transaction,
        platform_version,
    )?;

    #[cfg(debug_assertions)]
    phases.end_phase("finalize_block_proposal");

    drop(transaction_guard);

    //FIXME: tell tenderdash about the problem instead
    // This can not go to production!
    if let Some(error) = block_finalization_outcome
        .validation_result
        .errors
        .into_iter()
        .next()
    {
        return Err(Error::Abci(error));
    }

    let result = app.commit_transaction(platform_version);

    // Mainnet's vote-cleanup incident began at 32326 (platform#2309). Tenderdash#966
    // let validators continue after the resulting commit conflict with partially committed
    // state and updated caches. Reproduce that outcome only for the expected Busy error.
    // The upper bound must match Drive::remove_all_votes_given_by_identities: starting
    // at 32329, vote deletions stay inside the block transaction again.
    let config = &app.platform().config;
    let historical_conflict = config.network == Network::Mainnet
        && config.abci.chain_id == "evo1"
        && (32326..32329).contains(&block_height)
        && matches!(
            &result,
            Err(Error::Drive(drive::error::Error::GroveDB(error)))
                if matches!(
                    error.as_ref(),
                    drive::grovedb::Error::StorageError(
                        drive::grovedb_storage::error::Error::RocksDBError(error)
                    ) if error.kind() == rocksdb::ErrorKind::Busy
                )
        );

    if historical_conflict {
        tracing::warn!(
            error = ?result.as_ref().err(),
            block_height,
            "historical mainnet vote-cleanup commit conflict; proceeding as the \
             network did at the time (see platform#2309, tenderdash#966)"
        );

        // The block's saved platform state was in the failed transaction, so
        // what is on disk is behind the state cache this block published as
        // saved. Mark all of it unsaved again: the next block then writes the
        // full record and every entry rather than only its own changes on top
        // of stale ones, which a restart would otherwise read back.
        let platform = app.platform();
        let mut state = platform.state.load().as_ref().clone();
        state.mark_all_unsaved();
        platform.state.store(Arc::new(state));
    } else {
        // A failed commit leaves caches ahead of durable state. Restart Drive so the
        // caches are restored from disk before retrying the block.
        result.expect("commit transaction");
    }

    #[cfg(debug_assertions)]
    phases.end_phase("commit_transaction");

    // The block is durable now, so the contracts it read and rewrote through its transaction
    // are committed state: promote them to the global cache. This must follow the commit.
    // Promoting earlier would serve an uncommitted block's definitions to committed-state
    // readers and, worse, let a query that read committed state between the promotion and
    // the commit (still the pre-block definition) publish it as current afterwards.
    app.platform()
        .drive
        .cache
        .data_contracts
        .merge_and_clear_block_cache();

    #[cfg(debug_assertions)]
    phases.end_phase("promote_data_contract_cache");

    app.platform()
        .committed_block_height_guard
        .store(block_height, Ordering::Release);

    // After the height, by which whoever makes an order knows that they have run.
    for transaction in &ran {
        app.platform().bills.forget(transaction);
    }

    // The proofs of the state after this block, for the same state transitions. Outside
    // consensus: it reads committed state, and a transition that cannot be proved is skipped.
    app.platform()
        .prove_registered_state_transitions_after_block(
            state_transition_proofs_before_block,
            block_height,
        );

    #[cfg(debug_assertions)]
    phases.end_phase_if(
        proves_registered_state_transitions,
        "prove_registered_state_transitions_after_block",
    );

    // Reclaim the storage of any TTL'd time-range buckets the block's
    // transaction flat-dropped (grovedb#848 / PR #849): the drops' redo
    // records became visible at the commit above, and the flush turns them
    // into DB-level range tombstones. Outside consensus by design — it
    // never touches the root hash, the report is telemetry, and a failure
    // leaves the records in place for the next flush (or the startup
    // flush) to retry, so the finalized block is unaffected.
    match app
        .platform()
        .drive
        .clean_up_dropped_trees(platform_version)
    {
        Ok(CleanedUpTrees { report, flush }) => {
            if let Some(Err(error)) = flush {
                tracing::warn!(
                    ?error,
                    "failed to flush GroveDB before freeing the storage of dropped trees"
                );
            }
            if report.reclaimed_records > 0 || report.skipped_live > 0 {
                tracing::debug!(
                    reclaimed_records = report.reclaimed_records,
                    skipped_live = report.skipped_live,
                    "flushed pending prefix drops"
                );
            }
            // A record whose liveness check failed stays queued and is
            // retried on the next flush; a count that keeps coming back
            // points at a storage fault or undecodable bytes.
            if report.unresolved_records > 0 {
                tracing::warn!(
                    unresolved_records = report.unresolved_records,
                    first_unresolved_error = report.first_unresolved_error.as_deref(),
                    "pending prefix drops left unresolved; records persist and will be retried"
                );
            }
        }
        Err(error) => {
            tracing::warn!(
                ?error,
                "failed to flush pending prefix drops; records persist and will be retried"
            );
        }
    }

    #[cfg(debug_assertions)]
    phases.end_phase("flush_pending_prefix_drops");

    // Create GroveDB checkpoint after the transaction is committed (so it captures
    // committed state). Checkpoints are restore points, auxiliary to the block: the
    // block is final once the commit above succeeded, and the transaction and block
    // execution context are already consumed, so a checkpoint failure must not be
    // reported as a failed block. Every node checkpoints at the same heights, so a
    // failed attempt is retried once right here, at this height, and otherwise the
    // checkpoint is skipped: the attempt leaves nothing behind and counts as this
    // interval's, so `should_checkpoint` does not ask again before the next one.
    if block_finalization_outcome.checkpoint_needed {
        let platform = app.platform();
        let result = platform
            .create_grovedb_checkpoint(platform_version)
            .or_else(|error| {
                tracing::warn!(
                    ?error,
                    block_height,
                    "failed to create grovedb checkpoint; retrying once"
                );
                platform.create_grovedb_checkpoint(platform_version)
            });
        match result {
            Ok(()) => {
                metrics::abci_last_checkpoint_height(block_height);
                tracing::debug!(block_height, "created grovedb checkpoint");
            }
            Err(error) => {
                metrics::abci_checkpoint_failed();
                tracing::error!(
                    ?error,
                    block_height,
                    "failed to create grovedb checkpoint twice after committing the block; \
                     the block is final and this checkpoint is skipped"
                );
            }
        }
    }

    #[cfg(debug_assertions)]
    phases.end_phase_if(
        block_finalization_outcome.checkpoint_needed,
        "create_grovedb_checkpoint",
    );
    // Merge this handler's phases into the totals before the block is counted.
    #[cfg(debug_assertions)]
    drop(phases);
    #[cfg(debug_assertions)]
    perf::end_block(block_height);

    Ok(proto::ResponseFinalizeBlock {
        retain_height: 0,
        propose_next_block_immediately: block_finalization_outcome.propose_next_block_immediately,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abci::app::{FullAbciApplication, TransactionalApplication};
    use crate::config::{CheckpointStep, PlatformConfig};
    use crate::execution::engine::consensus_params_update::activation_consensus_params;
    use crate::execution::types::block_execution_context::v0::{
        BlockExecutionContextV0, BlockExecutionContextV0Setters,
    };
    use crate::execution::types::block_execution_context::BlockExecutionContext;
    use crate::execution::types::block_state_info::v0::BlockStateInfoV0;
    use crate::platform_types::epoch_info::v0::EpochInfoV0;
    use crate::platform_types::epoch_info::EpochInfo;
    use crate::platform_types::platform::Platform;
    use crate::platform_types::platform_state::PlatformState;
    use crate::platform_types::withdrawal::unsigned_withdrawal_txs::v0::UnsignedWithdrawalTxs;
    use crate::platform_types::withdrawal::unsigned_withdrawal_txs_by_round::UnsignedWithdrawalTxsByRound;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::version::PlatformVersion;
    use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
    use drive::drive::system::pending_random_requests::{
        PendingRandomRequests, PendingRandomRequestsV0,
    };
    use drive::error::{drive::DriveError, Error as StorageError};
    use drive::grovedb::Transaction;
    use std::sync::{Arc, Mutex, RwLock};
    use tenderdash_abci::proto::abci::CommitInfo;
    use tenderdash_abci::proto::google::protobuf::Timestamp;
    use tenderdash_abci::proto::types::{
        Block, BlockId, BlockSeed, Data, EvidenceList, Header, PartSetHeader,
    };
    use tenderdash_abci::proto::version::Consensus;
    use tracing_subscriber::layer::SubscriberExt;

    /// An ABCI application whose `commit_transaction` always fails.
    ///
    /// Injects either a real RocksDB error or an unrelated execution error to verify
    /// that only historical transaction conflicts are tolerated.
    struct FailingCommitApplication<'a> {
        platform: &'a Platform<MockCoreRPCLike>,
        commit_error: RwLock<Option<Error>>,
        transaction: RwLock<Option<Transaction<'a>>>,
        block_execution_context: RwLock<Option<BlockExecutionContext>>,
        unsigned_withdrawal_txs_by_round: RwLock<UnsignedWithdrawalTxsByRound>,
    }

    impl PlatformApplication<MockCoreRPCLike> for FailingCommitApplication<'_> {
        fn platform(&self) -> &Platform<MockCoreRPCLike> {
            self.platform
        }
    }

    impl BlockExecutionApplication for FailingCommitApplication<'_> {
        fn block_execution_context(&self) -> &RwLock<Option<BlockExecutionContext>> {
            &self.block_execution_context
        }

        fn unsigned_withdrawal_txs_by_round(&self) -> &RwLock<UnsignedWithdrawalTxsByRound> {
            &self.unsigned_withdrawal_txs_by_round
        }
    }

    impl<'a> TransactionalApplication<'a> for FailingCommitApplication<'a> {
        fn start_transaction(&self) {
            let transaction = self.platform.drive.grove.start_transaction();
            self.transaction.write().unwrap().replace(transaction);
        }

        fn transaction(&self) -> &RwLock<Option<Transaction<'a>>> {
            &self.transaction
        }

        fn commit_transaction(&self, _platform_version: &PlatformVersion) -> Result<(), Error> {
            // Consume the transaction like the real implementation would, then fail.
            self.transaction.write().unwrap().take();
            Err(self
                .commit_error
                .write()
                .unwrap()
                .take()
                .expect("commit error"))
        }
    }

    const BLOCK_HASH: [u8; 32] = [1u8; 32];
    const APP_HASH: [u8; 32] = [2u8; 32];

    /// The block execution context `finalize_block` expects for a block at `height`.
    fn block_execution_context(
        platform_state: PlatformState,
        height: u64,
        block_time_ms: u64,
        previous_block_time_ms: Option<u64>,
    ) -> BlockExecutionContext {
        BlockExecutionContextV0 {
            block_state_info: BlockStateInfoV0 {
                height,
                round: 0,
                block_time_ms,
                previous_block_time_ms,
                proposer_pro_tx_hash: [0u8; 32],
                core_chain_locked_height: 1,
                block_hash: Some(BLOCK_HASH),
                app_hash: Some(APP_HASH),
            }
            .into(),
            epoch_info: EpochInfo::V0(EpochInfoV0 {
                current_epoch_index: 0,
                previous_epoch_index: None,
                is_epoch_change: false,
            }),
            unsigned_withdrawal_transactions: UnsignedWithdrawalTxs::default(),
            block_address_balance_changes: Default::default(),
            block_platform_state: platform_state,
            proposer_results: None,
            consensus_params_record: None,
        }
        .into()
    }

    /// The finalize request for the block [`block_execution_context`] describes.
    fn finalize_block_request(
        chain_id: String,
        quorum_hash: [u8; 32],
        height: u64,
        block_time_ms: u64,
    ) -> proto::RequestFinalizeBlock {
        proto::RequestFinalizeBlock {
            commit: Some(CommitInfo {
                round: 0,
                quorum_hash: quorum_hash.to_vec(),
                block_signature: vec![0u8; 96],
                threshold_vote_extensions: vec![],
            }),
            misbehavior: vec![],
            hash: BLOCK_HASH.to_vec(),
            height: height as i64,
            round: 0,
            block: Some(Block {
                last_block_seed: None,
                witness_part_set_header: None,
                header: Some(Header {
                    version: Some(Consensus { block: 0, app: 1 }),
                    chain_id,
                    height: height as i64,
                    time: Some(Timestamp {
                        seconds: (block_time_ms / 1000) as i64,
                        nanos: 0,
                    }),
                    last_block_id: None,
                    last_commit_hash: vec![0u8; 32],
                    data_hash: vec![0u8; 32],
                    validators_hash: vec![0u8; 32],
                    next_validators_hash: vec![0u8; 32],
                    consensus_hash: vec![0u8; 32],
                    next_consensus_hash: vec![0u8; 32],
                    app_hash: APP_HASH.to_vec(),
                    results_hash: vec![0u8; 32],
                    evidence_hash: vec![],
                    proposed_app_version: 1,
                    proposer_pro_tx_hash: vec![0u8; 32],
                    core_chain_locked_height: 1,
                }),
                data: Some(Data { txs: vec![] }),
                evidence: Some(EvidenceList { evidence: vec![] }),
                last_commit: None,
                core_chain_lock: None,
            }),
            block_id: Some(BlockId {
                hash: BLOCK_HASH.to_vec(),
                part_set_header: Some(PartSetHeader {
                    total: 0,
                    hash: vec![0u8; 32],
                }),
                state_id: vec![0u8; 32],
            }),
        }
    }

    /// Runs `finalize_block` at `height` against a platform configured with `config`, with a
    /// commit that is guaranteed to fail.
    fn finalize_block_with_failing_commit(
        config: PlatformConfig,
        height: u64,
        commit_error: Error,
    ) -> Result<proto::ResponseFinalizeBlock, Error> {
        let platform: TempPlatform<MockCoreRPCLike> = TestPlatformBuilder::new()
            .with_config(config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        finalize_block_with_failing_commit_on(&platform, height, commit_error)
    }

    /// Like [`finalize_block_with_failing_commit`], on a platform the caller keeps
    /// so it can inspect the state left behind.
    fn finalize_block_with_failing_commit_on(
        platform: &TempPlatform<MockCoreRPCLike>,
        height: u64,
        commit_error: Error,
    ) -> Result<proto::ResponseFinalizeBlock, Error> {
        let app = FailingCommitApplication {
            platform: &platform.platform,
            commit_error: RwLock::new(Some(commit_error)),
            transaction: Default::default(),
            block_execution_context: Default::default(),
            unsigned_withdrawal_txs_by_round: Default::default(),
        };

        app.start_transaction();

        let platform_state = (**platform.state.load()).clone();
        let quorum_hash: [u8; 32] = platform_state.current_validator_set_quorum_hash().into();
        let block_time_ms = 1_700_000_000_000u64;

        app.block_execution_context
            .write()
            .unwrap()
            .replace(block_execution_context(
                platform_state,
                height,
                block_time_ms,
                None,
            ));

        let request = finalize_block_request(
            platform.config.abci.chain_id.clone(),
            quorum_hash,
            height,
            block_time_ms,
        );

        finalize_block::<_, MockCoreRPCLike>(&app, request)
    }

    #[test]
    fn should_forward_the_sidecar_header_and_the_seed_but_omit_witnesses_on_reexecution() {
        let mut request = finalize_block_request("chain".into(), [1; 32], 2, 1000);
        let header = PartSetHeader {
            total: 1,
            hash: vec![42; 32],
        };
        let block = request.block.as_mut().unwrap();
        block.witness_part_set_header = Some(header.clone());
        block.last_block_seed = Some(BlockSeed {
            height: 1,
            signature: vec![7; 96],
        });
        let replay = process_proposal_request(&request).unwrap();
        assert!(replay.witnesses_omitted);
        assert!(replay.witnesses.is_empty());
        assert_eq!(replay.witness_part_set_header, Some(header));
        assert_eq!(replay.last_block_seed, vec![7; 96]);
    }

    /// Runs a block through `finalize_block` on `app`, committing it into `platform` for real.
    fn finalize_real_block<'a>(
        platform: &'a TempPlatform<MockCoreRPCLike>,
        app: &FullAbciApplication<'a, MockCoreRPCLike>,
        height: u64,
        block_time_ms: u64,
        previous_block_time_ms: Option<u64>,
    ) -> Result<proto::ResponseFinalizeBlock, Error> {
        app.start_transaction();

        let platform_state = (**platform.state.load()).clone();
        let quorum_hash: [u8; 32] = platform_state.current_validator_set_quorum_hash().into();

        app.block_execution_context
            .write()
            .unwrap()
            .replace(block_execution_context(
                platform_state,
                height,
                block_time_ms,
                previous_block_time_ms,
            ));

        let request = finalize_block_request(
            platform.config.abci.chain_id.clone(),
            quorum_hash,
            height,
            block_time_ms,
        );

        finalize_block::<_, MockCoreRPCLike>(app, request)
    }

    #[test]
    fn should_leave_votes_uncommitted_when_storing_consensus_params_fails() {
        let mut config = PlatformConfig::default_testnet();
        config.testing_configs.block_commit_signature_verification = false;
        let platform = TestPlatformBuilder::new()
            .with_config(config)
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform.platform);
        let state = platform.state.load_full();
        let quorum_hash = state.current_validator_set_quorum_hash().into();
        let time = 1_700_000_000_000;
        let mut proposal = block_execution_context((*state).clone(), 1, time, None);
        // A record on a legacy block forces the storage operation to fail.
        proposal.set_consensus_params_record(Default::default());
        app.start_transaction();
        app.block_execution_context
            .write()
            .unwrap()
            .replace(proposal);
        let votes = &platform.drive.cache.protocol_versions_counter;
        let next_version = PlatformVersion::latest().protocol_version;
        votes.write().set_block_cache_version_count(next_version, 1);

        let request =
            finalize_block_request(platform.config.abci.chain_id.clone(), quorum_hash, 1, time);
        let error = finalize_block(&app, request).unwrap_err();
        assert!(matches!(
            error,
            Error::Drive(StorageError::Drive(DriveError::VersionNotActive { method, .. }))
                if method == "store_consensus_params_bytes"
        ));
        assert!(!votes.read().global_cache.contains_key(&next_version));
    }

    #[test]
    fn should_persist_only_the_finalized_consensus_params_record_across_restart() {
        // The last version whose first block names its parameters itself.
        let version = PlatformVersion::get(17).unwrap();
        let mut config = PlatformConfig::default_testnet();
        config.testing_configs.block_commit_signature_verification = false;
        let platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .set_genesis_state();
        let params = activation_consensus_params(config.network, version).unwrap();
        {
            let app = FullAbciApplication::new(&platform.platform);
            let state = platform.state.load_full();
            let quorum_hash = state.current_validator_set_quorum_hash().into();
            let time = 1_700_000_000_000;
            // The chain starts on the previous protocol and the selected block activates.
            assert!(!state.split_form_active_at_height(1).unwrap());
            let mut block_state = (*state).clone();
            block_state.set_current_protocol_version_in_consensus(version.protocol_version);
            block_state.set_next_epoch_protocol_version(version.protocol_version);
            let mut proposal = block_execution_context(block_state, 1, time, None);
            let mut discarded = proposal.clone();
            discarded.set_consensus_params_record(Default::default());
            app.start_transaction();
            app.block_execution_context
                .write()
                .unwrap()
                .replace(discarded);
            let update = platform
                .consensus_params_update(
                    state.current_platform_version().unwrap(),
                    &mut proposal,
                    app.transaction().read().unwrap().as_ref().unwrap(),
                    version,
                )
                .unwrap();
            assert_eq!(update.as_ref(), Some(&params));
            assert_eq!(proposal.consensus_params_record(), Some(&params));
            app.block_execution_context
                .write()
                .unwrap()
                .replace(proposal);
            assert_eq!(
                platform.fetch_consensus_params(None, version).unwrap(),
                None
            );
            let request =
                finalize_block_request(config.abci.chain_id.clone(), quorum_hash, 1, time);
            finalize_block(&app, request).unwrap();
            assert_eq!(
                platform.fetch_consensus_params(None, version).unwrap(),
                Some(params.clone())
            );
        }
        drop(platform.platform);
        let reopened = TempPlatform::open_with_tempdir(platform.tempdir, config);
        assert!(!reopened
            .state
            .load()
            .split_form_active_at_height(1)
            .unwrap());
        assert!(reopened
            .state
            .load()
            .split_form_active_at_height(2)
            .unwrap());
        assert_eq!(
            reopened.fetch_consensus_params(None, version).unwrap(),
            Some(params)
        );
    }

    /// The data contract block cache is promoted to the global cache by this handler, after
    /// the commit. A contract the block rewrote must replace the committed copy a concurrent
    /// reader left in the global cache, and the block's record of rewrites must be reset.
    #[test]
    fn finalize_block_promotes_the_data_contract_block_cache_after_the_commit() {
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
        use drive::drive::contract::DataContractFetchInfo;

        let mut config = PlatformConfig::default_testnet();
        config.testing_configs.block_commit_signature_verification = false;
        let platform: TempPlatform<MockCoreRPCLike> = TestPlatformBuilder::new()
            .with_config(config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let app = FullAbciApplication::new(&platform.platform);
        let cache = &platform.drive.cache.data_contracts;

        // What a concurrent committed-state reader left behind, and what the block wrote.
        let committed = DataContractFetchInfo::dpns_contract_fixture(
            PlatformVersion::latest().protocol_version,
        );
        let contract_id = committed.contract.id().to_buffer();
        let mut rewritten = committed.clone();
        rewritten
            .contract
            .set_version(committed.contract.version() + 1);
        cache.insert_committed(Arc::new(committed.clone()), cache.committed_generation());
        cache.mark_modified_in_block(contract_id);
        cache.insert_block(Arc::new(rewritten.clone()));
        let generation_before = cache.committed_generation();

        finalize_real_block(&platform, &app, 1, 1_700_000_000_000, None)
            .expect("the block must finalize");

        assert_eq!(platform.state.load().last_committed_block_height(), 1);
        assert_eq!(
            cache
                .get(contract_id, false)
                .expect("the global cache must hold the promoted contract")
                .contract
                .version(),
            rewritten.contract.version(),
            "the block's definition must replace the committed copy once the block is committed"
        );
        assert!(
            !cache.is_modified_in_block(contract_id),
            "the record of the block's rewrites must be reset by the promotion"
        );
        assert_ne!(
            generation_before,
            cache.committed_generation(),
            "committed-state reads that began before the commit must no longer be able to publish"
        );
    }

    /// Records the events emitted while `capture` runs, to assert a failure is observable.
    #[derive(Clone, Default)]
    struct CapturedLogs(Arc<Mutex<Vec<(tracing::Level, String)>>>);

    impl CapturedLogs {
        fn capture<T>(&self, f: impl FnOnce() -> T) -> T {
            let subscriber = tracing_subscriber::registry().with(self.clone());
            tracing::subscriber::with_default(subscriber, f)
        }

        fn events(&self) -> Vec<(tracing::Level, String)> {
            self.0.lock().unwrap().clone()
        }

        fn has(&self, level: tracing::Level, needle: &str) -> bool {
            self.events()
                .iter()
                .any(|(event_level, message)| *event_level == level && message.contains(needle))
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for CapturedLogs {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            struct Message(String);

            impl tracing::field::Visit for Message {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }

            let mut message = Message(String::new());
            event.record(&mut message);
            self.0
                .lock()
                .unwrap()
                .push((*event.metadata().level(), message.0));
        }
    }

    fn mainnet_evo1_config() -> PlatformConfig {
        let mut config = PlatformConfig::default_mainnet();
        config.abci.chain_id = "evo1".to_string();
        config.testing_configs.block_commit_signature_verification = false;
        config
    }

    /// Produce the actual RocksDB error returned when another transaction writes the same key.
    fn busy_commit_error() -> Error {
        let directory = tempfile::tempdir().expect("temporary database directory");
        let db = rocksdb::OptimisticTransactionDB::<rocksdb::SingleThreaded>::open_default(
            directory.path(),
        )
        .expect("open database");
        let transaction = db.transaction();
        transaction
            .put(b"key", b"pending")
            .expect("transaction write");
        db.put(b"key", b"committed").expect("independent write");
        let error = transaction
            .commit()
            .expect_err("conflicting commit must fail");
        assert_eq!(error.kind(), rocksdb::ErrorKind::Busy);
        drive::grovedb::Error::StorageError(drive::grovedb_storage::error::Error::RocksDBError(
            error,
        ))
        .into()
    }

    #[test]
    fn finalize_block_tolerates_busy_commit_on_mainnet_evo1_during_incident() {
        for height in 32326..32329 {
            let result = finalize_block_with_failing_commit(
                mainnet_evo1_config(),
                height,
                busy_commit_error(),
            );
            assert!(
                result.is_ok(),
                "historical conflict at {height}: {result:?}"
            );
        }
    }

    /// The block's saved platform state sat in the transaction that failed to
    /// commit, so the published state cache is ahead of the full record on disk.
    /// The handler must leave it dirty, or the next historical block writes only
    /// the small record on top of a stale full one.
    #[test]
    fn finalize_block_leaves_the_state_dirty_after_a_tolerated_commit_conflict() {
        let platform: TempPlatform<MockCoreRPCLike> = TestPlatformBuilder::new()
            .with_config(mainnet_evo1_config())
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        finalize_block_with_failing_commit_on(&platform, 32326, busy_commit_error())
            .expect("the incident's commit conflict is tolerated");

        let state = platform.state.load();
        assert!(
            state.heavy_fields_dirty,
            "a block whose commit failed must not leave the state cache clean"
        );
        assert!(
            state.masternode_changes.rewrite_all && state.validator_set_changes.rewrite_all,
            "its entries were in the failed transaction too"
        );
    }

    #[test]
    #[should_panic(expected = "commit transaction")]
    fn finalize_block_panics_on_busy_commit_before_incident() {
        let _ =
            finalize_block_with_failing_commit(mainnet_evo1_config(), 32325, busy_commit_error());
    }

    #[test]
    #[should_panic(expected = "commit transaction")]
    fn finalize_block_panics_on_busy_commit_on_mainnet_evo1_at_32329() {
        // The second crash is prevented by keeping vote deletions inside the transaction
        // at 32329, not by tolerating another failed commit here.
        let _ =
            finalize_block_with_failing_commit(mainnet_evo1_config(), 32329, busy_commit_error());
    }

    #[test]
    #[should_panic(expected = "commit transaction")]
    fn finalize_block_panics_on_busy_commit_outside_mainnet() {
        let mut config = PlatformConfig::default_testnet();
        config.abci.chain_id = "evo1".to_string();
        config.testing_configs.block_commit_signature_verification = false;
        let _ = finalize_block_with_failing_commit(config, 32326, busy_commit_error());
    }

    #[test]
    #[should_panic(expected = "commit transaction")]
    fn finalize_block_panics_on_busy_commit_with_another_mainnet_chain_id() {
        let mut config = mainnet_evo1_config();
        config.abci.chain_id = "another-chain".to_string();
        let _ = finalize_block_with_failing_commit(config, 32326, busy_commit_error());
    }

    #[test]
    #[should_panic(expected = "commit transaction")]
    fn finalize_block_panics_on_io_error_during_incident() {
        // A regular file cannot serve as RocksDB's write-ahead log directory.
        let directory = tempfile::tempdir().expect("temporary database directory");
        let file = tempfile::NamedTempFile::new().expect("temporary file");
        let mut options = rocksdb::Options::default();
        options.create_if_missing(true);
        options.set_wal_dir(file.path());
        let error = rocksdb::OptimisticTransactionDB::<rocksdb::SingleThreaded>::open(
            &options,
            directory.path(),
        )
        .expect_err("WAL path is not a directory");
        assert_eq!(error.kind(), rocksdb::ErrorKind::IOError);
        let error = drive::grovedb::Error::StorageError(
            drive::grovedb_storage::error::Error::RocksDBError(error),
        )
        .into();
        let _ = finalize_block_with_failing_commit(mainnet_evo1_config(), 32328, error);
    }

    #[test]
    #[should_panic(expected = "commit transaction")]
    fn finalize_block_panics_on_execution_error_during_incident() {
        let error = Error::Execution(ExecutionError::CorruptedCodeExecution(
            "injected commit failure",
        ));
        let _ = finalize_block_with_failing_commit(mainnet_evo1_config(), 32326, error);
    }

    #[test]
    fn finalize_block_fails_when_no_transaction() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc();

        let app = FullAbciApplication::<MockCoreRPCLike>::new(&platform.platform);

        // The block execution context is the finalized block's, but no transaction was started
        app.block_execution_context
            .write()
            .unwrap()
            .replace(block_execution_context(
                (**platform.state.load()).clone(),
                1,
                1_700_000_000_000,
                None,
            ));
        let request = proto::RequestFinalizeBlock {
            hash: BLOCK_HASH.to_vec(),
            height: 1,
            round: 0,
            ..Default::default()
        };

        let result = finalize_block::<_, MockCoreRPCLike>(&app, request);
        assert!(
            matches!(
                result,
                Err(Error::Execution(ExecutionError::NotInTransaction(_)))
            ),
            "Expected NotInTransaction error, got: {result:?}"
        );
    }

    /// Without a block execution context the finalized block is executed again, which takes the
    /// block the request carries.
    #[test]
    fn finalize_block_without_a_block_execution_context_fails_when_the_request_has_no_block() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc();

        let app = FullAbciApplication::<MockCoreRPCLike>::new(&platform.platform);

        // Start a transaction but do not set block execution context
        app.start_transaction();

        let request = proto::RequestFinalizeBlock {
            hash: vec![0u8; 32],
            height: 1,
            round: 0,
            ..Default::default()
        };

        let result = finalize_block::<_, MockCoreRPCLike>(&app, request);
        assert!(
            matches!(result, Err(Error::Abci(AbciError::BadRequest(_)))),
            "Expected BadRequest error, got: {result:?}"
        );
    }

    /// The hint Drive gives Tenderdash rides on the ABCI response: off when nothing waits for
    /// the next block, on when a withdrawal transaction is queued and waits to be signed.
    #[test]
    fn finalize_block_reports_pending_withdrawal_work_to_tenderdash() {
        let mut config = PlatformConfig::default_testnet();
        config.testing_configs.block_commit_signature_verification = false;
        let platform: TempPlatform<MockCoreRPCLike> = TestPlatformBuilder::new()
            .with_config(config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_version = PlatformVersion::latest();
        let app = FullAbciApplication::new(&platform.platform);
        let first_time = 1_700_000_000_000u64;

        // Nothing queued: Tenderdash may wait for transactions before the next block.
        let response =
            finalize_real_block(&platform, &app, 1, first_time, None).expect("finalize block");
        assert!(!response.propose_next_block_immediately);

        // A pooled withdrawal transaction waits in the queue for the next block to sign it.
        let transaction = platform.drive.grove.start_transaction();
        let mut drive_operations = vec![];
        platform
            .drive
            .add_enqueue_untied_withdrawal_transaction_operations(
                vec![(1, vec![7u8; 32])],
                1_000_000,
                &mut drive_operations,
                platform_version,
            )
            .expect("expected to enqueue a withdrawal transaction");
        platform
            .drive
            .apply_drive_operations(
                drive_operations,
                true,
                &BlockInfo::default(),
                Some(&transaction),
                platform_version,
            )
            .expect("expected to apply the enqueue operations");
        platform
            .drive
            .commit_transaction(transaction, &platform_version.drive)
            .expect("expected to commit the queued transaction");

        let response =
            finalize_real_block(&platform, &app, 2, first_time + 1_000, Some(first_time))
                .expect("finalize block");
        assert!(response.propose_next_block_immediately);

        // The emergency switch that stops transfers to Core is off: the next block signs
        // nothing, so the transaction that still waits is no reason to hurry.
        let running = PlatformState::clone(&platform.state.load());
        let mut stopped = running.clone();
        stopped.set_emergency_switch_status(
            EmergencySwitch::StopTransfersToCore,
            EmergencySwitchStatus::default()
                .advance(3, 4, first_time + 1_000, platform_version)
                .expect("advances"),
        );
        platform.state.store(Arc::new(stopped));
        let response = finalize_real_block(
            &platform,
            &app,
            3,
            first_time + 2_000,
            Some(first_time + 1_000),
        )
        .expect("finalize block");
        assert!(!response.propose_next_block_immediately);

        // Without the switch the same queue asks for the next block again.
        let mut resumed = PlatformState::clone(&platform.state.load());
        resumed.set_emergency_switch_statuses(Default::default());
        platform.state.store(Arc::new(resumed));
        let response = finalize_real_block(
            &platform,
            &app,
            4,
            first_time + 3_000,
            Some(first_time + 2_000),
        )
        .expect("finalize block");
        assert!(response.propose_next_block_immediately);
    }

    /// The hint is on as well when the block asked for random values: the next one draws them.
    #[test]
    fn finalize_block_reports_pending_random_requests_to_tenderdash() {
        let mut config = PlatformConfig::default_testnet();
        config.testing_configs.block_commit_signature_verification = false;
        let platform: TempPlatform<MockCoreRPCLike> = TestPlatformBuilder::new()
            .with_config(config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_version = PlatformVersion::latest();
        let app = FullAbciApplication::new(&platform.platform);
        let first_time = 1_700_000_000_000u64;

        let response =
            finalize_real_block(&platform, &app, 1, first_time, None).expect("finalize block");
        assert!(!response.propose_next_block_immediately);

        platform
            .drive
            .store_pending_random_requests(
                &PendingRandomRequests::V0(PendingRandomRequestsV0 {
                    block_info: BlockInfo::default(),
                    protocol_version: platform_version.protocol_version,
                    documents: vec![],
                }),
                None,
                platform_version,
            )
            .expect("expected to store the requests");
        let response =
            finalize_real_block(&platform, &app, 2, first_time + 1_000, Some(first_time))
                .expect("finalize block");
        assert!(response.propose_next_block_immediately);
    }

    fn checkpointing_config() -> PlatformConfig {
        let mut config = PlatformConfig::default_testnet();
        config.testing_configs.block_commit_signature_verification = false;
        config.testing_configs.disable_checkpoints = false;
        config
    }

    fn checkpointing_platform() -> TempPlatform<MockCoreRPCLike> {
        TestPlatformBuilder::new()
            .with_config(checkpointing_config())
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state()
    }

    fn inject_checkpoint_faults(
        platform: &TempPlatform<MockCoreRPCLike>,
        faults: impl IntoIterator<Item = CheckpointStep>,
    ) {
        platform
            .config
            .testing_configs
            .checkpoint_faults
            .lock()
            .unwrap()
            .extend(faults);
    }

    fn registered_checkpoint_heights(platform: &TempPlatform<MockCoreRPCLike>) -> Vec<u64> {
        platform.drive.checkpoints.load().keys().copied().collect()
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is before the unix epoch")
            .as_millis() as u64
    }

    /// Block times for three blocks: two inside the current checkpoint interval and
    /// one at the same offset into the next. They sit a minute past the interval
    /// start, so neither the clock advancing during the test nor the boundary
    /// itself can move a block into the neighbouring interval, and none of them is
    /// old enough to count as history.
    fn block_times_around_a_checkpoint_interval() -> [u64; 3] {
        let interval_ms = PlatformVersion::latest()
            .drive_abci
            .checkpoints
            .frequency_seconds as u64
            * 1000;
        let now = now_ms();
        let first = now - now % interval_ms + 60_000;
        [first, first + 1_000, first + interval_ms]
    }

    const ALL_CHECKPOINT_STEPS: [CheckpointStep; 4] = [
        CheckpointStep::CreateDirectory,
        CheckpointStep::CreateCheckpoint,
        CheckpointStep::WriteState,
        CheckpointStep::OpenCheckpoint,
    ];

    /// The checkpoint runs after the commit, so a failing step must not fail the
    /// block. A transient failure is retried once at the same height, which keeps
    /// this node's checkpoint heights aligned with the rest of the network, and the
    /// retry's checkpoint spends the interval like any other.
    #[test]
    fn finalize_block_retries_a_failed_checkpoint_once_at_the_same_height() {
        for step in ALL_CHECKPOINT_STEPS {
            let platform = checkpointing_platform();
            let app = FullAbciApplication::new(&platform.platform);
            let checkpoints_path = platform.config.db_path.join("checkpoints");
            let [first_time, second_time, _] = block_times_around_a_checkpoint_interval();

            inject_checkpoint_faults(&platform, [step]);

            let logs = CapturedLogs::default();
            let response = logs
                .capture(|| finalize_real_block(&platform, &app, 1, first_time, None))
                .unwrap_or_else(|error| {
                    panic!("{step:?}: the block is committed, so it must succeed: {error:?}")
                });
            assert_eq!(response.retain_height, 0);

            // The commit stands and the committed-height guard follows it
            assert_eq!(platform.state.load().last_committed_block_height(), 1);
            assert_eq!(
                platform
                    .committed_block_height_guard
                    .load(Ordering::Relaxed),
                1,
                "{step:?}"
            );

            // The retry created the checkpoint at this block's height
            assert_eq!(
                registered_checkpoint_heights(&platform),
                vec![1],
                "{step:?}"
            );
            assert_eq!(
                platform
                    .checkpoint_platform_states
                    .load()
                    .get(&1)
                    .map(|state| state.last_committed_block_height()),
                Some(1),
                "{step:?}"
            );
            assert!(
                checkpoints_path
                    .join("1")
                    .join("platform_state.bin")
                    .is_file(),
                "{step:?}"
            );

            // The first failure is observable, and no checkpoint was skipped
            assert!(
                logs.has(tracing::Level::WARN, "retrying once"),
                "{step:?}: {:?}",
                logs.events()
            );
            assert!(
                !logs.has(tracing::Level::ERROR, "checkpoint"),
                "{step:?}: {:?}",
                logs.events()
            );

            // The next block in the same interval does not checkpoint again
            finalize_real_block(&platform, &app, 2, second_time, Some(first_time))
                .unwrap_or_else(|error| panic!("{step:?}: second block: {error:?}"));
            assert_eq!(
                registered_checkpoint_heights(&platform),
                vec![1],
                "{step:?}"
            );
            assert!(!checkpoints_path.join("2").exists(), "{step:?}");
        }
    }

    /// When the immediate retry fails too, the checkpoint is skipped rather than
    /// retried at a later block: the block still succeeds, the failed attempts
    /// leave nothing behind, the failure is logged, the rest of the interval makes
    /// no attempt, and the next interval boundary checkpoints again.
    #[test]
    fn finalize_block_skips_a_checkpoint_that_fails_twice() {
        for step in ALL_CHECKPOINT_STEPS {
            let platform = checkpointing_platform();
            let app = FullAbciApplication::new(&platform.platform);
            let checkpoints_path = platform.config.db_path.join("checkpoints");
            let [first_time, second_time, next_interval_time] =
                block_times_around_a_checkpoint_interval();

            inject_checkpoint_faults(&platform, [step, step]);

            let logs = CapturedLogs::default();
            let response = logs
                .capture(|| finalize_real_block(&platform, &app, 1, first_time, None))
                .unwrap_or_else(|error| {
                    panic!("{step:?}: the block is committed, so it must succeed: {error:?}")
                });
            assert_eq!(response.retain_height, 0);

            // The commit stands and the committed-height guard follows it
            assert_eq!(platform.state.load().last_committed_block_height(), 1);
            assert_eq!(
                platform
                    .committed_block_height_guard
                    .load(Ordering::Relaxed),
                1,
                "{step:?}"
            );

            // Both attempts ran, registered nothing, and left nothing on disk
            assert!(
                platform
                    .config
                    .testing_configs
                    .checkpoint_faults
                    .lock()
                    .unwrap()
                    .is_empty(),
                "{step:?}: both injected faults must have been consumed"
            );
            assert!(
                registered_checkpoint_heights(&platform).is_empty(),
                "{step:?}"
            );
            assert!(
                platform.checkpoint_platform_states.load().is_empty(),
                "{step:?}"
            );
            assert!(!checkpoints_path.join("1").exists(), "{step:?}");

            // The skip is observable
            assert!(
                logs.has(tracing::Level::ERROR, "this checkpoint is skipped"),
                "{step:?}: {:?}",
                logs.events()
            );

            // The rest of the interval makes no attempt at all
            let logs = CapturedLogs::default();
            logs.capture(|| finalize_real_block(&platform, &app, 2, second_time, Some(first_time)))
                .unwrap_or_else(|error| panic!("{step:?}: second block: {error:?}"));
            assert!(
                registered_checkpoint_heights(&platform).is_empty(),
                "{step:?}"
            );
            assert!(!checkpoints_path.join("2").exists(), "{step:?}");
            assert!(
                !logs
                    .events()
                    .iter()
                    .any(|(_, message)| message.contains("checkpoint")),
                "{step:?}: no attempt expected in the same interval: {:?}",
                logs.events()
            );

            // The next interval boundary checkpoints again
            finalize_real_block(&platform, &app, 3, next_interval_time, Some(second_time))
                .unwrap_or_else(|error| panic!("{step:?}: third block: {error:?}"));
            assert_eq!(
                platform
                    .committed_block_height_guard
                    .load(Ordering::Relaxed),
                3,
                "{step:?}"
            );
            assert_eq!(
                registered_checkpoint_heights(&platform),
                vec![3],
                "{step:?}"
            );
            assert_eq!(
                platform
                    .checkpoint_platform_states
                    .load()
                    .get(&3)
                    .map(|state| state.last_committed_block_height()),
                Some(3),
                "{step:?}"
            );
            assert!(
                checkpoints_path
                    .join("3")
                    .join("platform_state.bin")
                    .is_file(),
                "{step:?}"
            );
        }
    }

    /// The attempt record survives a restart: a node restarted inside the interval
    /// after a skipped checkpoint still makes no attempt until the next interval
    /// boundary, so its checkpoint heights stay the network's.
    #[test]
    fn finalize_block_keeps_skipping_a_failed_checkpoint_after_a_restart() {
        let platform = checkpointing_platform();
        let app = FullAbciApplication::new(&platform.platform);
        let [first_time, second_time, next_interval_time] =
            block_times_around_a_checkpoint_interval();

        inject_checkpoint_faults(
            &platform,
            [CheckpointStep::WriteState, CheckpointStep::WriteState],
        );
        finalize_real_block(&platform, &app, 1, first_time, None).expect("first block");
        assert!(registered_checkpoint_heights(&platform).is_empty());

        // Restart: release the database and reopen it from the same directory
        drop(app);
        let TempPlatform { platform, tempdir } = platform;
        drop(platform);
        let platform = TempPlatform::open_with_tempdir(tempdir, checkpointing_config());
        let app = FullAbciApplication::new(&platform.platform);

        assert_eq!(platform.state.load().last_committed_block_height(), 1);
        assert_eq!(
            platform
                .last_checkpoint_attempt_block_time_ms
                .load(Ordering::Relaxed),
            first_time,
            "the attempt record is loaded from disk"
        );

        // The rest of the interval still makes no attempt
        let logs = CapturedLogs::default();
        logs.capture(|| finalize_real_block(&platform, &app, 2, second_time, Some(first_time)))
            .expect("second block after the restart");
        assert!(registered_checkpoint_heights(&platform).is_empty());
        assert!(
            !logs
                .events()
                .iter()
                .any(|(_, message)| message.contains("checkpoint")),
            "no attempt expected in the same interval: {:?}",
            logs.events()
        );

        // The next interval boundary checkpoints again
        finalize_real_block(&platform, &app, 3, next_interval_time, Some(second_time))
            .expect("third block after the restart");
        assert_eq!(registered_checkpoint_heights(&platform), vec![3]);
    }

    fn restart(platform: TempPlatform<MockCoreRPCLike>) -> TempPlatform<MockCoreRPCLike> {
        let TempPlatform { platform, tempdir } = platform;
        drop(platform);
        TempPlatform::open_with_tempdir(tempdir, checkpointing_config())
    }

    /// Whether a block is due a checkpoint, on a schedule of one checkpoint a second.
    fn checkpoint_is_due(
        platform: &TempPlatform<MockCoreRPCLike>,
        block_time_ms: u64,
        previous_block_time_ms: u64,
    ) -> bool {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version.drive_abci.checkpoints.frequency_seconds = 1;
        let context = block_execution_context(
            (**platform.state.load()).clone(),
            2,
            block_time_ms,
            Some(previous_block_time_ms),
        );
        platform
            .should_checkpoint(&context, &platform_version)
            .expect("should checkpoint")
            .is_some()
    }

    /// A restart opens the checkpoint, which touches its directory, so a schedule that counted
    /// from the directory's time would skip the boundary the restart straddled.
    #[test]
    fn a_restart_should_not_move_the_checkpoint_schedule() {
        let platform = checkpointing_platform();
        let app = FullAbciApplication::new(&platform.platform);
        let now = now_ms();
        let first_time = now - now % 1_000 - 5_000;
        finalize_real_block(&platform, &app, 1, first_time, None).expect("first block");
        assert_eq!(registered_checkpoint_heights(&platform), vec![1]);
        drop(app);

        let same_interval = first_time + 1;
        let next_interval = first_time + 1_000;
        assert!(!checkpoint_is_due(&platform, same_interval, first_time));
        assert!(checkpoint_is_due(&platform, next_interval, first_time));

        let platform = restart(platform);

        assert_eq!(registered_checkpoint_heights(&platform), vec![1]);
        assert_eq!(
            platform
                .drive
                .checkpoints
                .load()
                .get(&1)
                .map(|checkpoint| checkpoint.timestamp_ms),
            Some(first_time)
        );
        assert!(!checkpoint_is_due(&platform, same_interval, first_time));
        assert!(checkpoint_is_due(&platform, next_interval, first_time));
    }

    /// A node stopped between a checkpoint's database and its platform state is left with a
    /// latest checkpoint that no proof can be served from.
    #[test]
    fn a_restart_should_delete_a_checkpoint_without_a_readable_platform_state() {
        for unreadable in [None, Some(b"not a state".as_slice())] {
            let platform = checkpointing_platform();
            let app = FullAbciApplication::new(&platform.platform);
            let [first_time, _, next_interval_time] = block_times_around_a_checkpoint_interval();
            finalize_real_block(&platform, &app, 1, first_time, None).expect("first block");
            finalize_real_block(&platform, &app, 2, next_interval_time, Some(first_time))
                .expect("second block");
            assert_eq!(registered_checkpoint_heights(&platform), vec![1, 2]);
            drop(app);
            let checkpoints_path = platform.config.db_path.join("checkpoints");
            let state_path = checkpoints_path.join("2").join("platform_state.bin");
            match unreadable {
                None => std::fs::remove_file(&state_path).expect("remove the state"),
                Some(bytes) => std::fs::write(&state_path, bytes).expect("overwrite the state"),
            }

            let platform = restart(platform);

            assert_eq!(registered_checkpoint_heights(&platform), vec![1]);
            assert!(checkpoints_path.join("1").is_dir());
            assert!(!checkpoints_path.join("2").exists());
            assert_eq!(
                platform
                    .checkpoint_platform_states
                    .load()
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                vec![1]
            );
        }
    }

    /// A node that comes back after several intervals reaches recent blocks part way through
    /// one. A checkpoint there would be at a height no other node has.
    #[test]
    fn a_node_catching_up_should_wait_for_the_next_checkpoint_boundary() {
        let platform = checkpointing_platform();
        let app = FullAbciApplication::new(&platform.platform);
        let now = now_ms();
        let first_time = now - now % 1_000 - 5_000;
        finalize_real_block(&platform, &app, 1, first_time, None).expect("first block");
        drop(app);
        let platform = restart(platform);

        let interval_start = first_time + 3_000;
        assert!(!checkpoint_is_due(
            &platform,
            interval_start + 200,
            interval_start + 100
        ));
        assert!(checkpoint_is_due(
            &platform,
            interval_start + 1_000,
            interval_start + 200
        ));
    }

    /// Without a checkpoint a node serves no address proofs, so it takes one part way through
    /// an interval too, though not in the interval of an attempt that failed.
    #[test]
    fn a_node_without_a_checkpoint_should_not_wait_for_a_boundary() {
        let platform = checkpointing_platform();
        let now = now_ms();
        let attempt_time = now - now % 1_000 - 5_000;
        platform
            .last_checkpoint_attempt_block_time_ms
            .store(attempt_time, Ordering::Relaxed);
        assert!(registered_checkpoint_heights(&platform).is_empty());

        assert!(!checkpoint_is_due(
            &platform,
            attempt_time + 200,
            attempt_time + 100
        ));
        assert!(checkpoint_is_due(
            &platform,
            attempt_time + 3_200,
            attempt_time + 3_100
        ));
    }

    mod state_transition_execution_proofs {
        use super::*;
        use crate::abci::handler::check_tx;
        use crate::platform_types::platform_state::PlatformStateV0Methods;
        use crate::platform_types::state_transition_execution_proofs::{
            BlockProvingBudget, MAX_PROVED_BYTES_PER_BLOCK,
        };
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use dapi_grpc::platform::v0::tenderdash_block_proof::BlockId as ProofBlockId;
        use dpp::address_funds::PlatformAddress;
        use dpp::dash_to_credits;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contracts::SystemDataContract;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        use dpp::identity::signer::Signer;
        use dpp::identity::{
            Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel,
        };
        use dpp::platform_value::Value;
        use dpp::prelude::Identifier;
        use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
        use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
        use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
        use dpp::state_transition::batch_transition::batched_transition::{
            BatchedTransition, DocumentTransition,
        };
        use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
        use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
        use dpp::state_transition::batch_transition::document_create_transition::{
            DocumentCreateTransition, DocumentCreateTransitionV0,
        };
        use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
        use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
        use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
        use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
        use dpp::state_transition::proof_result::EntryState;
        use dpp::state_transition::proof_result::StateTransitionProofResult;
        use dpp::state_transition::proof_result::{StateEntry, StateKey};
        use dpp::state_transition::split_form::RawStateTransition;
        use dpp::state_transition::StateTransition;
        use dpp::system_data_contracts::load_system_data_contract;
        use dpp::util::hash::hash_single;
        use dpp::version::mocks::v8_test::TEST_PLATFORM_V8;
        use drive::drive::Drive;
        use drive::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
        use drive_proof_verifier::block_proof::block_id_hash;
        use rand::rngs::StdRng;
        use rand::SeedableRng;
        use simple_signer::signer::SimpleSigner;
        use std::collections::BTreeMap;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        /// The code of `IdentityNotFoundError`.
        const IDENTITY_NOT_FOUND: u32 = 20000;

        const FIRST_BLOCK_TIME_MS: u64 = 1_700_000_000_000;
        const SECOND_BLOCK_TIME_MS: u64 = 1_700_000_003_000;
        const TRANSFER_AMOUNT: u64 = 500_000;

        /// The registration lease of a test's waiting client.
        const LEASE: [u8; 16] = [7; 16];

        fn lease_of(index: u64) -> [u8; 16] {
            let mut lease = [0; 16];
            lease[..8].copy_from_slice(&index.to_be_bytes());
            lease
        }

        struct Sender {
            identity: Identity,
            signer: SimpleSigner,
            transfer_key: IdentityPublicKey,
        }

        fn platform() -> TempPlatform<MockCoreRPCLike> {
            let mut config = PlatformConfig::default_testnet();
            config.testing_configs.block_commit_signature_verification = false;
            TestPlatformBuilder::new()
                .with_config(config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// An identity with a transfer key and a balance of one Dash, added to committed state.
        fn sender(platform: &mut TempPlatform<MockCoreRPCLike>, seed: u64) -> Sender {
            let platform_version = PlatformVersion::latest();
            let credits = dash_to_credits!(1.0);
            let mut rng = StdRng::seed_from_u64(seed);
            let mut signer = SimpleSigner::default();

            let (master_key, master_private_key) =
                IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("expected a master key");
            signer.add_identity_public_key(master_key.clone(), master_private_key);

            let (transfer_key, transfer_private_key) =
                IdentityPublicKey::random_key_with_known_attributes(
                    1,
                    &mut rng,
                    Purpose::TRANSFER,
                    SecurityLevel::CRITICAL,
                    KeyType::ECDSA_SECP256K1,
                    None,
                    platform_version,
                )
                .expect("expected a transfer key");
            signer.add_identity_public_key(transfer_key.clone(), transfer_private_key);

            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: BTreeMap::from([(0, master_key), (1, transfer_key.clone())]),
                balance: credits,
                revision: 0,
            }
            .into();

            platform
                .drive
                .add_to_system_credits(credits, None, platform_version)
                .expect("expected to add to system credits");
            platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add the identity");

            Sender {
                identity,
                signer,
                transfer_key,
            }
        }

        async fn transfer(sender: &Sender, recipient_id: Identifier, nonce: u64) -> Vec<u8> {
            let transfer: IdentityCreditTransferTransition = IdentityCreditTransferTransitionV0 {
                identity_id: sender.identity.id(),
                recipient_id,
                amount: TRANSFER_AMOUNT,
                nonce,
                user_fee_increase: 0,
                signature_public_key_id: sender.transfer_key.id(),
                signature: Default::default(),
            }
            .into();

            let mut state_transition: StateTransition = transfer.into();
            let data = state_transition
                .signable_bytes()
                .expect("expected signable bytes");
            state_transition.set_signature(
                sender
                    .signer
                    .sign(&sender.transfer_key, data.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            state_transition
                .serialize_to_bytes()
                .expect("expected to serialize")
        }

        /// An ABCI application that runs `before_commit` when the new platform state is there and
        /// the block is not committed yet.
        struct HeldCommitApplication<'a, F> {
            app: FullAbciApplication<'a, MockCoreRPCLike>,
            before_commit: F,
        }

        impl<F> PlatformApplication<MockCoreRPCLike> for HeldCommitApplication<'_, F> {
            fn platform(&self) -> &Platform<MockCoreRPCLike> {
                self.app.platform
            }
        }

        impl<F> BlockExecutionApplication for HeldCommitApplication<'_, F> {
            fn block_execution_context(&self) -> &RwLock<Option<BlockExecutionContext>> {
                &self.app.block_execution_context
            }

            fn unsigned_withdrawal_txs_by_round(&self) -> &RwLock<UnsignedWithdrawalTxsByRound> {
                &self.app.unsigned_withdrawal_txs_by_round
            }
        }

        impl<'a, F: Fn()> TransactionalApplication<'a> for HeldCommitApplication<'a, F> {
            fn start_transaction(&self) {
                self.app.start_transaction()
            }

            fn transaction(&self) -> &RwLock<Option<Transaction<'a>>> {
                self.app.transaction()
            }

            fn commit_transaction(&self, platform_version: &PlatformVersion) -> Result<(), Error> {
                (self.before_commit)();
                self.app.commit_transaction(platform_version)
            }
        }

        fn check(
            platform: &Platform<MockCoreRPCLike>,
            transaction: &[u8],
            check_tx_type: proto::CheckTxType,
        ) -> Result<u32, Error> {
            let request = proto::RequestCheckTx {
                tx: transaction.to_vec(),
                r#type: check_tx_type as i32,
                witness: Default::default(),
            };
            check_tx(platform, &platform.core_rpc, request).map(|response| response.code)
        }

        /// The block creates the sender. A check that begins before the block is committed must not
        /// say that the sender does not exist.
        #[tokio::test]
        async fn should_check_a_transaction_with_the_committed_block_and_not_before() {
            const TYPES: [proto::CheckTxType; 2] =
                [proto::CheckTxType::New, proto::CheckTxType::Recheck];
            let platform_version = PlatformVersion::latest();
            let mut platform = checkpointing_platform();
            let recipient = sender(&mut platform, 8);
            let sender = sender(&mut checkpointing_platform(), 7);
            let transaction = transfer(&sender, recipient.identity.id(), 1).await;
            for check_tx_type in TYPES {
                let code = check(&platform, &transaction, check_tx_type).expect("an answer");
                assert_eq!(code, IDENTITY_NOT_FOUND, "{check_tx_type:?}");
            }

            std::thread::scope(|scope| {
                let (answer, answers) = mpsc::channel();
                let checks = TYPES.map(|check_tx_type| {
                    let (begin, begun) = mpsc::channel::<()>();
                    let (answer, platform) = (answer.clone(), &platform.platform);
                    let transaction = transaction.as_slice();
                    scope.spawn(move || {
                        begun.recv().expect("the block is about to be committed");
                        let checked = check(platform, transaction, check_tx_type);
                        answer.send((check_tx_type, checked)).expect("sent");
                    });
                    begin
                });
                drop(answer);
                let app = HeldCommitApplication {
                    app: FullAbciApplication::new(&platform.platform),
                    before_commit: || {
                        assert_eq!(platform.state.load().last_committed_block_height(), 1);
                        for begin in &checks {
                            begin.send(()).expect("a check waits");
                        }
                        let answered = answers.recv_timeout(Duration::from_millis(50));
                        assert!(answered.is_err(), "answered too early: {answered:?}");
                    },
                };
                app.start_transaction();
                {
                    let guard = app.transaction().read().unwrap();
                    platform
                        .drive
                        .add_to_system_credits(
                            sender.identity.balance(),
                            guard.as_ref(),
                            platform_version,
                        )
                        .expect("expected to add to system credits");
                    platform
                        .drive
                        .add_new_identity(
                            sender.identity.clone(),
                            false,
                            &BlockInfo::default(),
                            true,
                            guard.as_ref(),
                            platform_version,
                        )
                        .expect("expected to add the identity");
                }
                let state = PlatformState::clone(&platform.state.load());
                let quorum_hash = state.current_validator_set_quorum_hash().into();
                let block_time_ms = block_times_around_a_checkpoint_interval()[0];
                app.block_execution_context()
                    .write()
                    .unwrap()
                    .replace(block_execution_context(state, 1, block_time_ms, None));
                let chain_id = platform.config.abci.chain_id.clone();
                let request = finalize_block_request(chain_id, quorum_hash, 1, block_time_ms);
                finalize_block::<_, MockCoreRPCLike>(&app, request)
                    .expect("the block must finalize");

                for _ in TYPES {
                    // A slow machine may take longer to commit than a check waits
                    match answers.recv().expect("an answer") {
                        (_, Ok(0)) => {}
                        (check_tx_type, Err(error)) => assert!(
                            matches!(
                                error,
                                Error::Execution(ExecutionError::CheckTxStateNotCommitted)
                            ),
                            "{check_tx_type:?}: {error}"
                        ),
                        (check_tx_type, Ok(code)) => {
                            panic!("{check_tx_type:?}: refused with {code}")
                        }
                    }
                }
            });

            for check_tx_type in TYPES {
                let code = check(&platform, &transaction, check_tx_type).expect("an answer");
                assert_eq!(code, 0, "{check_tx_type:?}");
            }
        }

        /// Runs a block that holds `raw_state_transitions` through `finalize_block` on `app`,
        /// committing it into `platform` for real. The transitions are applied to the block's
        /// transaction first, as processing the block's proposal would have.
        fn finalize_real_block_with_state_transitions<'a>(
            platform: &'a TempPlatform<MockCoreRPCLike>,
            app: &FullAbciApplication<'a, MockCoreRPCLike>,
            height: u64,
            block_time_ms: u64,
            previous_block_time_ms: Option<u64>,
            raw_state_transitions: Vec<Vec<u8>>,
        ) -> Vec<StateTransitionExecutionResult> {
            app.start_transaction();

            let platform_state = (**platform.state.load()).clone();
            let platform_version = platform_state
                .current_platform_version()
                .expect("expected a platform version");
            let quorum_hash: [u8; 32] = platform_state.current_validator_set_quorum_hash().into();

            let results = {
                let transaction_guard = app.transaction().read().unwrap();
                let transaction = transaction_guard
                    .as_ref()
                    .expect("expected the block's transaction");
                platform
                    .platform
                    .process_raw_state_transitions(
                        &raw_state_transitions,
                        &platform_state,
                        &BlockInfo::default(),
                        transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process the state transitions")
                    .into_execution_results()
            };

            app.block_execution_context
                .write()
                .unwrap()
                .replace(block_execution_context(
                    platform_state,
                    height,
                    block_time_ms,
                    previous_block_time_ms,
                ));

            let mut request = finalize_block_request(
                platform.config.abci.chain_id.clone(),
                quorum_hash,
                height,
                block_time_ms,
            );
            request
                .block
                .as_mut()
                .expect("expected the request to hold a block")
                .data = Some(Data {
                txs: raw_state_transitions,
            });

            finalize_block::<_, MockCoreRPCLike>(app, request).expect("the block must finalize");

            results
        }

        fn committed_root(platform: &TempPlatform<MockCoreRPCLike>) -> [u8; 32] {
            platform
                .drive
                .grove
                .root_hash(None, &PlatformVersion::latest().drive.grove_version)
                .unwrap()
                .expect("expected a root hash")
        }

        /// The balances of the sender and the recipient of a credit transfer that `proof`
        /// holds, and the root hash `proof` verifies against.
        fn transfer_balances_in(raw_state_transition: &[u8], proof: &[u8]) -> ([u8; 32], u64, u64) {
            let state_transition =
                StateTransition::deserialize_from_bytes_untrusted(raw_state_transition)
                    .expect("expected to deserialize the transfer");

            let (root_hash, outcome) = Drive::verify_state_transition_was_executed_with_proof(
                &state_transition,
                &BlockInfo::default(),
                proof,
                &|_| Ok(None),
                PlatformVersion::latest(),
            )
            .expect("expected the proof to verify");

            let StateTransitionProofResult::VerifiedBalanceTransfer(sender, recipient) =
                outcome.into_result()
            else {
                panic!("expected the balances of a credit transfer");
            };

            (
                root_hash,
                sender.balance.expect("expected the sender's balance"),
                recipient.balance.expect("expected the recipient's balance"),
            )
        }

        #[tokio::test]
        async fn should_prove_the_state_before_and_after_the_block_of_a_registered_state_transition(
        ) {
            let mut platform = platform();
            let alice = sender(&mut platform, 200);
            let bob = sender(&mut platform, 201);
            let carol = sender(&mut platform, 202);
            let app = FullAbciApplication::new(&platform.platform);
            let proofs = &platform.state_transition_execution_proofs;

            // A first block, so that the block under test has a committed block before it
            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let registered = transfer(&alice, bob.identity.id(), 1).await;
            let not_registered = transfer(&carol, bob.identity.id(), 1).await;
            let registered_hash = hash_single(&registered);
            let never_in_a_block = [9u8; 32];
            proofs
                .register(registered_hash, LEASE)
                .expect("expected to register");
            proofs
                .register(never_in_a_block, LEASE)
                .expect("expected to register");

            let root_before_block = committed_root(&platform);

            let results = finalize_real_block_with_state_transitions(
                &platform,
                &app,
                2,
                SECOND_BLOCK_TIME_MS,
                Some(FIRST_BLOCK_TIME_MS),
                vec![registered.clone(), not_registered.clone()],
            );

            let root_after_block = committed_root(&platform);
            let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
                &results[0]
            else {
                panic!("expected the registered transfer to succeed");
            };

            let proof = proofs
                .get(&registered_hash)
                .expect("expected the registered transition to be proved");

            // Each side names the block it is of
            assert_eq!(proof.before.metadata.height, 1);
            assert_eq!(proof.before.metadata.time_ms, FIRST_BLOCK_TIME_MS);
            assert_eq!(proof.after.metadata.height, 2);
            assert_eq!(proof.after.metadata.time_ms, SECOND_BLOCK_TIME_MS);

            // Each side names its block by the hash a client derives from the id of that
            // block: the hash it compares with a wait's transaction receipt, whose block
            // proof carries the id as Tenderdash serves it. Every block here is finalized
            // with the same id.
            let finalized = finalize_block_request(String::new(), [0; 32], 2, 0)
                .block_id
                .expect("the finalize request names its block");
            let parts = finalized
                .part_set_header
                .expect("the block id has its part set header");
            let named_by_a_client = block_id_hash(&ProofBlockId {
                hash: finalized.hash,
                part_set_total: parts.total,
                part_set_hash: parts.hash,
                state_id: finalized.state_id,
            })
            .expect("the block id is hashed");
            assert_eq!(proof.after.proof.block_id_hash, named_by_a_client);
            assert_eq!(proof.before.proof.block_id_hash, named_by_a_client);

            // And verifies against the state that block left
            let (root_before, sender_before, recipient_before) =
                transfer_balances_in(&registered, &proof.before.proof.grovedb_proof);
            let (root_after, sender_after, recipient_after) =
                transfer_balances_in(&registered, &proof.after.proof.grovedb_proof);
            assert_eq!(root_before, root_before_block);
            assert_eq!(root_after, root_after_block);

            assert_eq!(
                sender_after,
                sender_before - TRANSFER_AMOUNT - fee_result.total_base_fee()
            );
            // The two proofs show what the block changed, not what one transition did: the
            // recipient was also paid by the other transfer of the block
            assert_eq!(recipient_after, recipient_before + 2 * TRANSFER_AMOUNT);

            // A proved transition is no longer waiting, one that was not registered has no
            // proof, and one that no block held is still waiting
            assert!(!proofs.is_registered(&registered_hash));
            assert_eq!(proofs.get(&hash_single(&not_registered)), None);
            assert!(proofs.is_registered(&never_in_a_block));
        }

        /// An identity update, signed by the identity's master key, that disables a key the
        /// identity does not hold: state validation refuses it after the signature and the
        /// nonce were accepted, so the block holds it and its signer pays for it.
        async fn update_disabling_a_key_the_identity_does_not_hold(owner: &Sender) -> Vec<u8> {
            let master_key = owner
                .identity
                .public_keys()
                .get(&0)
                .expect("expected the master key");
            let update: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: owner.identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: vec![],
                disable_public_keys: vec![99],
                user_fee_increase: 0,
                signature_public_key_id: master_key.id(),
                signature: Default::default(),
            }
            .into();

            let mut state_transition: StateTransition = update.into();
            let data = state_transition
                .signable_bytes()
                .expect("expected signable bytes");
            state_transition.set_signature(
                owner
                    .signer
                    .sign(master_key, data.as_slice())
                    .await
                    .expect("expected to sign"),
            );
            state_transition
                .serialize_to_bytes()
                .expect("expected to serialize")
        }

        /// The owner's balance and the entries `proof` holds for an identity update, and the
        /// root hash `proof` verifies against: read as the state before a block is, with
        /// nothing checked against what the update would leave.
        fn update_read_as_prior_state(
            raw_state_transition: &[u8],
            proof: &[u8],
        ) -> ([u8; 32], u64, Vec<StateEntry>) {
            let platform_version = PlatformVersion::latest();
            let state_transition =
                StateTransition::deserialize_from_bytes_untrusted(raw_state_transition)
                    .expect("expected to deserialize the update");

            let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
                &state_transition,
                &BlockInfo::default(),
                proof,
                &|_| panic!("an identity update names no contract"),
                platform_version,
                platform_version,
            )
            .expect("expected the proof to verify")
            .expect("expected the update to be read");

            let owner_balance = outcome
                .owner_balance()
                .expect("expected the owner's balance beside the entries");
            let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result()
            else {
                panic!("expected entries");
            };

            (root_hash, owner_balance, entries)
        }

        /// Finalize proves the transactions of the block that are registered, whatever their
        /// result: a transition the block refused after its signer paid is in the block as one
        /// that executed is, so it gets its pair too, and the pair shows the fee the refusal
        /// cost and that nothing else of the transition was applied.
        #[tokio::test]
        async fn should_prove_the_state_before_and_after_the_block_of_a_registered_state_transition_that_is_refused_and_paid(
        ) {
            let mut platform = platform();
            let alice = sender(&mut platform, 260);
            let app = FullAbciApplication::new(&platform.platform);
            let proofs = &platform.state_transition_execution_proofs;

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let refused = update_disabling_a_key_the_identity_does_not_hold(&alice).await;
            let refused_hash = hash_single(&refused);
            proofs
                .register(refused_hash, LEASE)
                .expect("expected to register");

            let root_before_block = committed_root(&platform);

            let results = finalize_real_block_with_state_transitions(
                &platform,
                &app,
                2,
                SECOND_BLOCK_TIME_MS,
                Some(FIRST_BLOCK_TIME_MS),
                vec![refused.clone()],
            );

            let root_after_block = committed_root(&platform);
            let StateTransitionExecutionResult::PaidConsensusError { actual_fees, .. } =
                &results[0]
            else {
                panic!(
                    "expected the update to be refused and paid for, got {:?}",
                    results[0]
                );
            };
            let fee = actual_fees.total_base_fee();
            assert!(fee > 0, "a paid refusal costs its signer a fee");

            let proof = proofs
                .get(&refused_hash)
                .expect("expected the refused transition to be proved");

            // Each side names the block it is of: the one before the refusal's, and the
            // refusal's own
            assert_eq!(proof.before.metadata.height, 1);
            assert_eq!(proof.before.metadata.time_ms, FIRST_BLOCK_TIME_MS);
            assert_eq!(proof.after.metadata.height, 2);
            assert_eq!(proof.after.metadata.time_ms, SECOND_BLOCK_TIME_MS);

            // Each side verifies against the state its block left, read as the state before
            // a block is: the refusal executed nothing a proof of execution could be held to
            let (root_before, balance_before, entries_before) =
                update_read_as_prior_state(&refused, &proof.before.proof.grovedb_proof);
            let (root_after, balance_after, entries_after) =
                update_read_as_prior_state(&refused, &proof.after.proof.grovedb_proof);
            assert_eq!(root_before, root_before_block);
            assert_eq!(root_after, root_after_block);
            assert_ne!(root_before, root_after);

            // The block took the fee and applied nothing else of the update: the revision
            // stands and the key it names is still not there
            assert_eq!(balance_after, balance_before - fee);
            assert_eq!(entries_after, entries_before);
            assert_eq!(entries_before.len(), 2);
            assert_eq!(
                entries_before
                    .iter()
                    .filter(|entry| matches!(entry.state, EntryState::Absent))
                    .count(),
                1,
                "the key the update names does not exist: {entries_before:?}"
            );

            // A proved refusal is no longer waiting, as a proved execution is not
            assert!(!proofs.is_registered(&refused_hash));
        }

        /// A clock that starts at `start` and is `step` later every time it is read after.
        fn stepping_clock(start: Instant, step: Duration) -> impl FnMut() -> Instant {
            let mut reads = 0u32;
            move || {
                let now = start + step * reads;
                reads += 1;
                now
            }
        }

        /// `count` transfers from `sender`, each registered, in the order of their nonces.
        async fn registered_transfers(
            platform: &TempPlatform<MockCoreRPCLike>,
            sender: &Sender,
            recipient_id: Identifier,
            count: u64,
        ) -> Vec<Vec<u8>> {
            let mut transfers = Vec::new();
            for nonce in 1..=count {
                let raw = transfer(sender, recipient_id, nonce).await;
                platform
                    .state_transition_execution_proofs
                    .register(hash_single(&raw), lease_of(nonce))
                    .expect("expected to register");
                transfers.push(raw);
            }
            transfers
        }

        #[tokio::test]
        async fn should_prove_every_registered_state_transition_of_a_block_while_its_budget_lasts()
        {
            let mut platform = platform();
            let alice = sender(&mut platform, 220);
            let bob = sender(&mut platform, 221);
            let app = FullAbciApplication::new(&platform.platform);

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let transfers = registered_transfers(&platform, &alice, bob.identity.id(), 40).await;

            // The node's own budget, on a clock that stands still, so that the machine the
            // test runs on does not decide how many are proved
            let started = Instant::now();
            let pending = platform.prove_registered_state_transitions_before_block_within(
                &transfers,
                BlockProvingBudget::NODE,
                || started,
            );
            assert_eq!(pending.len(), transfers.len());

            // Each proof counts twice against the block's bytes, and they all fit many times
            let counted: usize = pending
                .iter()
                .map(|pending| 2 * pending.before_bytes())
                .sum();
            assert!(counted * 8 < MAX_PROVED_BYTES_PER_BLOCK, "{counted}");
        }

        #[tokio::test]
        async fn should_stop_proving_the_registered_state_transitions_of_a_block_when_its_time_is_spent(
        ) {
            let mut platform = platform();
            let alice = sender(&mut platform, 224);
            let bob = sender(&mut platform, 225);
            let app = FullAbciApplication::new(&platform.platform);

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let transfers = registered_transfers(&platform, &alice, bob.identity.id(), 5).await;
            let budget = BlockProvingBudget {
                before: Duration::from_millis(3),
                ..BlockProvingBudget::NODE
            };

            // The clock is read when the pass starts and before each transaction, a
            // millisecond later each time: the third transaction is reached with the time
            // spent, so the first two are proved, in block order
            let pending = platform.prove_registered_state_transitions_before_block_within(
                &transfers,
                budget,
                stepping_clock(Instant::now(), Duration::from_millis(1)),
            );

            assert_eq!(
                pending
                    .iter()
                    .map(|pending| pending.hash())
                    .collect::<Vec<_>>(),
                transfers[..2].iter().map(hash_single).collect::<Vec<_>>()
            );
        }

        #[tokio::test]
        async fn should_spend_the_time_of_a_block_on_transactions_nobody_registered_too() {
            let mut platform = platform();
            let alice = sender(&mut platform, 226);
            let bob = sender(&mut platform, 227);
            let carol = sender(&mut platform, 228);
            let app = FullAbciApplication::new(&platform.platform);

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            // Three transactions nobody waits for come before the registered one
            let mut block = Vec::new();
            for nonce in 1..=3 {
                block.push(transfer(&carol, bob.identity.id(), nonce).await);
            }
            let registered = registered_transfers(&platform, &alice, bob.identity.id(), 1).await;
            block.extend(registered);
            let budget = |milliseconds| BlockProvingBudget {
                before: Duration::from_millis(milliseconds),
                ..BlockProvingBudget::NODE
            };
            let clock = || stepping_clock(Instant::now(), Duration::from_millis(1));

            // Passing over each of them took the time there was: it is spent when the
            // registered one is reached
            assert!(platform
                .prove_registered_state_transitions_before_block_within(&block, budget(4), clock())
                .is_empty());
            // With time left when it is reached, the registered one is proved
            assert_eq!(
                platform
                    .prove_registered_state_transitions_before_block_within(
                        &block,
                        budget(5),
                        clock()
                    )
                    .len(),
                1
            );
        }

        #[tokio::test]
        async fn should_not_keep_the_proofs_of_a_block_past_its_bytes() {
            let mut platform = platform();
            let alice = sender(&mut platform, 232);
            let bob = sender(&mut platform, 233);
            let app = FullAbciApplication::new(&platform.platform);
            let proofs = &platform.state_transition_execution_proofs;

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let transfers = registered_transfers(&platform, &alice, bob.identity.id(), 3).await;
            let started = Instant::now();
            let prove_within = |bytes| {
                platform.prove_registered_state_transitions_before_block_within(
                    &transfers,
                    BlockProvingBudget {
                        bytes,
                        ..BlockProvingBudget::NODE
                    },
                    || started,
                )
            };

            // The transfers have the same sender and recipient, so their proofs are alike
            let side = prove_within(usize::MAX)[0].before_bytes();

            // Each counts as a pair, twice its bytes: two fit and the third does not
            let two_pairs = 4 * side;
            assert_eq!(prove_within(two_pairs).len(), 2);
            assert_eq!(prove_within(two_pairs + 2 * side - 1).len(), 2);
            assert_eq!(prove_within(two_pairs + 2 * side).len(), 3);

            // Once the block is committed each pair is counted as it is, and one that does not
            // fit in what is left is not kept: its transition stays registered for its client
            let pending = prove_within(usize::MAX);
            finalize_real_block(
                &platform,
                &app,
                2,
                SECOND_BLOCK_TIME_MS,
                Some(FIRST_BLOCK_TIME_MS),
            )
            .expect("the second block must finalize");
            platform.prove_registered_state_transitions_after_block_within(
                pending,
                2,
                BlockProvingBudget {
                    bytes: two_pairs + side,
                    ..BlockProvingBudget::NODE
                },
                || started,
            );

            assert!(proofs.get(&hash_single(&transfers[0])).is_some());
            assert!(proofs.get(&hash_single(&transfers[1])).is_some());
            let not_kept = hash_single(&transfers[2]);
            assert_eq!(proofs.get(&not_kept), None);
            assert!(proofs.is_registered(&not_kept));
        }

        #[tokio::test]
        async fn should_stop_proving_the_state_after_a_block_when_its_time_is_spent() {
            let mut platform = platform();
            let alice = sender(&mut platform, 234);
            let bob = sender(&mut platform, 235);
            let app = FullAbciApplication::new(&platform.platform);
            let proofs = &platform.state_transition_execution_proofs;

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let transfers = registered_transfers(&platform, &alice, bob.identity.id(), 3).await;
            let started = Instant::now();
            let pending = platform.prove_registered_state_transitions_before_block_within(
                &transfers,
                BlockProvingBudget::NODE,
                || started,
            );
            assert_eq!(pending.len(), 3);
            finalize_real_block(
                &platform,
                &app,
                2,
                SECOND_BLOCK_TIME_MS,
                Some(FIRST_BLOCK_TIME_MS),
            )
            .expect("the second block must finalize");

            // The clock is read when the pass starts and before each transition, a millisecond
            // later each time: the second one is reached with the time spent
            platform.prove_registered_state_transitions_after_block_within(
                pending,
                2,
                BlockProvingBudget {
                    after: Duration::from_millis(2),
                    ..BlockProvingBudget::NODE
                },
                stepping_clock(Instant::now(), Duration::from_millis(1)),
            );

            // The first has its pair. The ones not reached have none, though the state before
            // the block was proved for them, and stay registered for their clients
            assert!(proofs.get(&hash_single(&transfers[0])).is_some());
            for raw in &transfers[1..] {
                let hash = hash_single(raw);
                assert_eq!(proofs.get(&hash), None);
                assert!(proofs.is_registered(&hash));
            }
        }

        #[tokio::test]
        async fn should_spend_the_time_of_a_block_on_registered_state_transitions_of_other_kinds() {
            let mut platform = platform();
            let alice = sender(&mut platform, 240);
            let bob = sender(&mut platform, 241);
            let app = FullAbciApplication::new(&platform.platform);

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let transfer = transfer(&alice, bob.identity.id(), 1).await;
            platform
                .state_transition_execution_proofs
                .register(hash_single(&transfer), LEASE)
                .expect("expected to register");

            // Each oversized batch takes time to decode but has no proof.
            let cap = PlatformVersion::latest()
                .system_limits
                .max_transitions_in_documents_batch;
            let mut block = (1..=3)
                .map(|n| registered_preorder_creates(&platform, u32::from(cap) + n).1)
                .collect::<Vec<_>>();
            block.push(transfer);
            let budget = |milliseconds| BlockProvingBudget {
                before: Duration::from_millis(milliseconds),
                ..BlockProvingBudget::NODE
            };
            let clock = || stepping_clock(Instant::now(), Duration::from_millis(1));

            // With time left after them, the transfer is proved
            assert_eq!(
                platform
                    .prove_registered_state_transitions_before_block_within(
                        &block,
                        budget(5),
                        clock()
                    )
                    .len(),
                1
            );
            // Without, it is not even decoded
            assert!(platform
                .prove_registered_state_transitions_before_block_within(&block, budget(4), clock())
                .is_empty());
        }

        #[tokio::test]
        async fn should_not_prove_a_registered_state_transition_whose_proof_clients_cannot_read() {
            let mut platform = platform();
            let alice = sender(&mut platform, 230);
            let bob = sender(&mut platform, 231);
            let app = FullAbciApplication::new(&platform.platform);
            let proofs = &platform.state_transition_execution_proofs;

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let registered = transfer(&alice, bob.identity.id(), 1).await;
            proofs
                .register(hash_single(&registered), LEASE)
                .expect("expected to register");

            // The block before ran at protocol version 11, whose GroveDB proofs have an envelope
            // clients refuse, and the network upgrades in the next block
            let old_version = PlatformVersion::get(11).expect("expected protocol version 11");
            let state_transition = StateTransition::deserialize_from_bytes_untrusted(&registered)
                .expect("expected to deserialize the transfer");
            let old_proof = platform
                .drive
                .prove_state_transition(&state_transition, None, old_version)
                .expect("expected to prove")
                .into_data()
                .expect("expected a proof");
            assert!(require_supported_grovedb_proof_envelope(&old_proof, "proof").is_err());

            let mut platform_state = (**platform.state.load()).clone();
            platform_state.set_current_protocol_version_in_consensus(11);
            platform.state.store(Arc::new(platform_state));

            let pending = platform.prove_registered_state_transitions_before_block(&[registered]);

            // No side a client would refuse is made, so no pair is kept for it
            assert!(pending.is_empty());
        }

        /// An unsigned batch of `creates` creates of DPNS preorders, registered: its proof
        /// needs no signature, only the contract its items name.
        fn registered_preorder_creates(
            platform: &TempPlatform<MockCoreRPCLike>,
            creates: u32,
        ) -> (StateTransition, Vec<u8>) {
            let creates = u8::try_from(creates)
                .expect("each registered preorder needs a distinct nonzero one-byte document ID");
            let transitions = (1..=creates)
                .map(|n| {
                    BatchedTransition::Document(DocumentTransition::Create(
                        DocumentCreateTransition::V0(DocumentCreateTransitionV0 {
                            base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                                id: Identifier::from([n; 32]),
                                identity_contract_nonce: u64::from(n),
                                document_type_name: "preorder".to_string(),
                                data_contract_id: SystemDataContract::DPNS.id(),
                            }),
                            entropy: [n; 32],
                            data: BTreeMap::from([(
                                "saltedDomainHash".to_string(),
                                Value::Bytes32([n; 32]),
                            )]),
                            prefunded_voting_balance: None,
                        }),
                    ))
                })
                .collect();
            let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
                owner_id: Identifier::from([6; 32]),
                transitions,
                ..Default::default()
            }));
            let raw = batch.serialize_to_bytes().expect("expected to serialize");
            platform
                .state_transition_execution_proofs
                .register(hash_single(&raw), lease_of(2_000 + u64::from(creates)))
                .expect("expected to register");
            (batch, raw)
        }

        #[tokio::test]
        async fn should_prove_the_state_before_a_registered_state_transition_read_as_entries() {
            let platform = platform();
            let app = FullAbciApplication::new(&platform.platform);
            let platform_version = PlatformVersion::latest();

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let sender = PlatformAddress::P2pkh([7; 20]);
            let recipient = PlatformAddress::P2pkh([8; 20]);
            let transfer: StateTransition =
                AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                    inputs: BTreeMap::from([(sender, (1, 500))]),
                    outputs: BTreeMap::from([(recipient, 500)]),
                    ..Default::default()
                })
                .into();
            let raw = transfer
                .serialize_to_bytes()
                .expect("expected to serialize");
            platform
                .state_transition_execution_proofs
                .register(hash_single(&raw), lease_of(3_000))
                .expect("expected to register");
            let root_before_block = committed_root(&platform);

            let pending = platform.prove_registered_state_transitions_before_block(&[raw]);
            assert_eq!(pending.len(), 1);

            // A client reads it as the state before the transfer: neither address holds
            // anything yet
            let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
                &transfer,
                &BlockInfo::default(),
                pending[0].before_grovedb_proof(),
                &|_| panic!("an address transfer names no contract"),
                platform_version,
                platform_version,
            )
            .expect("expected the proof to verify")
            .expect("expected the transfer to be read");

            assert_eq!(root_hash, root_before_block);
            let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result()
            else {
                panic!("expected entries");
            };
            assert_eq!(
                entries,
                vec![
                    StateEntry {
                        key: StateKey::AddressBalance { address: sender },
                        state: EntryState::Absent,
                    },
                    StateEntry {
                        key: StateKey::AddressBalance { address: recipient },
                        state: EntryState::Absent,
                    },
                ]
            );
        }

        #[tokio::test]
        async fn should_prove_the_state_before_a_registered_identity_update() {
            let mut platform = platform();
            let alice = sender(&mut platform, 238);
            let app = FullAbciApplication::new(&platform.platform);
            let platform_version = PlatformVersion::latest();

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            // An update that disables one of the identity's keys: its proof names that key
            // and the revision, however many keys the identity holds
            let update: StateTransition =
                IdentityUpdateTransition::V0(IdentityUpdateTransitionV0 {
                    identity_id: alice.identity.id(),
                    revision: 1,
                    disable_public_keys: vec![0],
                    ..Default::default()
                })
                .into();
            let raw = update.serialize_to_bytes().expect("expected to serialize");
            platform
                .state_transition_execution_proofs
                .register(hash_single(&raw), lease_of(4_000))
                .expect("expected to register");

            let pending = platform.prove_registered_state_transitions_before_block(&[raw]);
            assert_eq!(pending.len(), 1);

            let (_, outcome) = Drive::verify_state_transition_prior_state_with_proof(
                &update,
                &BlockInfo::default(),
                pending[0].before_grovedb_proof(),
                &|_| panic!("an identity update names no contract"),
                platform_version,
                platform_version,
            )
            .expect("expected the proof to verify")
            .expect("expected the update to be read");

            // The owner's balance beside the entries: the revision and the key it disables
            assert!(outcome.owner_balance().is_some());
            let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result()
            else {
                panic!("expected entries");
            };
            assert_eq!(entries.len(), 2);
            assert!(entries
                .iter()
                .all(|entry| matches!(entry.state, EntryState::Value(_))));
        }

        #[test]
        fn should_prove_the_state_before_a_registered_committed_split_update() {
            let mut platform = platform();
            let alice = sender(&mut platform, 238);
            let app = FullAbciApplication::new(&platform.platform);
            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None).unwrap();
            let mut state = (**platform.state.load()).clone();
            state.set_current_protocol_version_in_consensus(TEST_PLATFORM_V8.protocol_version);
            platform.state.store(Arc::new(state));

            let update = StateTransition::IdentityUpdate(
                IdentityUpdateTransitionV0 {
                    identity_id: alice.identity.id(),
                    revision: 1,
                    disable_public_keys: vec![0],
                    signature: vec![7; 65].into(),
                    ..Default::default()
                }
                .into(),
            );
            let raw = RawStateTransition::split(&update, None, &TEST_PLATFORM_V8).unwrap();
            let hash = raw.id();
            platform
                .state_transition_execution_proofs
                .register(hash, LEASE)
                .unwrap();
            let pending =
                platform.prove_registered_state_transitions_before_block(&[raw.transaction]);
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].hash(), hash);
            assert!(!pending[0].before_grovedb_proof().is_empty());
        }

        #[tokio::test]
        async fn should_prove_the_state_before_a_registered_batch_of_one_item() {
            let platform = platform();
            let app = FullAbciApplication::new(&platform.platform);
            let platform_version = PlatformVersion::latest();

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let (batch, raw) = registered_preorder_creates(&platform, 1);
            let root_before_block = committed_root(&platform);

            let pending = platform.prove_registered_state_transitions_before_block(&[raw]);
            assert_eq!(pending.len(), 1);

            // A client reads it as the state before the create: no preorder yet, and an owner
            // that does not exist yet has no balance
            let dpns = Arc::new(
                load_system_data_contract(SystemDataContract::DPNS, platform_version)
                    .expect("expected the DPNS contract"),
            );
            let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
                &batch,
                &BlockInfo::default(),
                pending[0].before_grovedb_proof(),
                &|id| Ok((*id == dpns.id()).then(|| dpns.clone())),
                platform_version,
                platform_version,
            )
            .expect("expected the proof to verify")
            .expect("expected the batch to be read");

            assert_eq!(root_hash, root_before_block);
            assert_eq!(outcome.owner_balance(), None);
            let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result()
            else {
                panic!("expected the keys of a batch");
            };
            assert_eq!(state.items.len(), 1);
            assert_eq!(state.items[0].entries.len(), 1);
            assert_eq!(state.items[0].entries[0].state, EntryState::Absent);
        }

        #[tokio::test]
        async fn should_not_prove_a_registered_batch_above_the_item_limit() {
            let platform = platform();
            let app = FullAbciApplication::new(&platform.platform);
            let platform_version = PlatformVersion::latest();

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let cap = platform_version
                .system_limits
                .max_transitions_in_documents_batch;
            let (batch, raw) = registered_preorder_creates(&platform, u32::from(cap) + 1);
            assert!(
                !Drive::state_transition_proof_has_fixed_keys(&batch, platform_version)
                    .expect("expected the prover to answer")
            );

            assert!(platform
                .prove_registered_state_transitions_before_block(&[raw])
                .is_empty());
        }

        #[tokio::test]
        async fn should_not_prove_the_state_before_a_block_before_protocol_version_16() {
            let mut platform = platform();
            let alice = sender(&mut platform, 236);
            let bob = sender(&mut platform, 237);
            let app = FullAbciApplication::new(&platform.platform);

            finalize_real_block(&platform, &app, 1, FIRST_BLOCK_TIME_MS, None)
                .expect("the first block must finalize");

            let (_, batch) = registered_preorder_creates(&platform, 1);
            let mut block = registered_transfers(&platform, &alice, bob.identity.id(), 1).await;
            block.push(batch);

            // The node proves both kinds at the protocol version that introduces the proof
            assert_eq!(
                platform
                    .prove_registered_state_transitions_before_block(&block)
                    .len(),
                2
            );

            let mut platform_state = (**platform.state.load()).clone();
            platform_state.set_current_protocol_version_in_consensus(15);
            platform.state.store(Arc::new(platform_state));

            // And none of any kind before it
            assert!(platform
                .prove_registered_state_transitions_before_block(&block)
                .is_empty());
        }

        #[tokio::test]
        async fn should_not_prove_a_registered_state_transition_of_the_first_block() {
            let mut platform = platform();
            let alice = sender(&mut platform, 210);
            let bob = sender(&mut platform, 211);
            let app = FullAbciApplication::new(&platform.platform);
            let proofs = &platform.state_transition_execution_proofs;

            let registered = transfer(&alice, bob.identity.id(), 1).await;
            let registered_hash = hash_single(&registered);
            proofs
                .register(registered_hash, LEASE)
                .expect("expected to register");

            // No block is committed before the first one, so no signed state exists to prove
            // the state before it against
            finalize_real_block_with_state_transitions(
                &platform,
                &app,
                1,
                FIRST_BLOCK_TIME_MS,
                None,
                vec![registered],
            );

            assert_eq!(proofs.get(&registered_hash), None);
            assert!(proofs.is_registered(&registered_hash));
        }
    }
}
