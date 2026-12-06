use dpp::block::epoch::Epoch;

use dpp::validation::SimpleValidationResult;

use drive::grovedb::Transaction;

use dpp::block::block_info::BlockInfo;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;

use tenderdash_abci::{
    proto::{
        types::{BlockId as ProtoBlockId, StateId},
        ToMillis,
    },
    signatures::Hashable,
};

use crate::abci::AbciError;

use crate::error::Error;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0Getters, BlockExecutionContextV0OwnedGetters,
};
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::execution::types::block_state_info::v0::{
    BlockStateInfoV0Getters, BlockStateInfoV0Methods,
};

use crate::platform_types::block_execution_outcome;
use crate::platform_types::cleaned_abci_messages::cleaned_block::v0::CleanedBlock;
use crate::platform_types::cleaned_abci_messages::finalized_block_cleaned_request::v0::FinalizeBlockCleanedRequest;

use crate::platform_types::commit::Commit;
use crate::platform_types::epoch_info::v0::EpochInfoV0Getters;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::validator_set::v0::ValidatorSetV0Getters;
use crate::rpc::core::CoreRPCLike;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Finalizes the block proposal by first validating it and then committing it to the state.
    ///
    /// This function first retrieves the block execution context and decomposes the request. It then checks
    /// if the received block matches the expected block information (height, round, hash, etc.). If everything
    /// matches, the function verifies the commit signature (if enabled) and the votes extensions. If all checks
    /// pass, the block is committed to the state.
    ///
    /// # Arguments
    ///
    /// * `request_finalize_block` - A `FinalizeBlockCleanedRequest` object containing the block proposal data.
    /// * `transaction` - A reference to a `Transaction` object.
    ///
    /// # Returns
    ///
    /// * `Result<BlockFinalizationOutcome, Error>` - If the block proposal passes all checks and is committed
    ///   to the state, it returns a `BlockFinalizationOutcome`. If any check fails, it returns an `Error`.
    ///
    pub(super) fn finalize_block_proposal_v0(
        &self,
        request_finalize_block: FinalizeBlockCleanedRequest,
        block_execution_context: BlockExecutionContext,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<block_execution_outcome::v0::BlockFinalizationOutcome, Error> {
        #[cfg(debug_assertions)]
        let mut phases = crate::perf::PhaseTimer::new("finalize_block_proposal");

        let mut validation_result = SimpleValidationResult::<AbciError>::new_with_errors(vec![]);

        let block_state_info = block_execution_context.block_state_info();
        let epoch_info = block_execution_context.epoch_info();
        let block_platform_state = block_execution_context.block_platform_state();

        // Let's decompose the request
        let FinalizeBlockCleanedRequest {
            commit: commit_info,
            misbehavior: _,
            hash,
            height,
            round,
            block,
            block_id,
        } = request_finalize_block;

        let CleanedBlock {
            header: block_header,
            data: _,
            evidence: _,
            last_commit: _,
            core_chain_lock: _,
        } = block;

        let block_id_hash = Into::<ProtoBlockId>::into(block_id.clone())
            .calculate_msg_hash(&self.config.abci.chain_id, height as i64, round as i32)
            .map_err(AbciError::from)?
            .try_into()
            .expect("invalid sha256 length");

        #[cfg(debug_assertions)]
        phases.end_phase("calculate_block_id_hash");

        //// Verification that commit is for our current executed block
        // When receiving the finalized block, we need to make sure info matches our current block

        // First let's check the basics, height, round and hash
        if !block_state_info.matches_expected_block_info(
            height,
            round,
            block_header.core_chain_locked_height,
            block_header.proposer_pro_tx_hash,
            hash,
            block_header.app_hash,
        )? {
            // we are on the wrong height or round
            validation_result.add_error(AbciError::WrongFinalizeBlockReceived(format!(
                "received a block for h: {} r: {}, block hash: {}, app_hash: {}, core height: {}, expected h: {} r: {}, block hash: {}, app_hash: {}, core height: {}",
                height,
                round,
                hex::encode(hash),
                hex::encode(block_header.app_hash),
                block_header.core_chain_locked_height,
                block_state_info.height(),
                block_state_info.round(),
                block_state_info.block_hash().map(hex::encode).unwrap_or("None".to_string()),
                hex::encode(block_state_info.app_hash().unwrap_or_default()),
                block_state_info.core_chain_locked_height()
            )));
            return Ok(validation_result.into());
        }

        // The state the block commits: after the block's random draws when its random beacon
        // was applied (`ApplyBlockRandomness`, or the commit's beacon in `FinalizeBlock`), which
        // is the state the precommits sign; the header's, the state before them, otherwise.
        // Added in place to this shipped generation: before protocol version 17 Tenderdash runs
        // a consensus version below 3, whose commits carry neither a beacon nor an app hash, so nothing
        // is applied, the app hash is the header's as before, and the check below never runs.
        let committed_app_hash = block_execution_context
            .applied_randomness()
            .map(|applied| applied.app_hash)
            .unwrap_or(block_header.app_hash);

        if let Some(commit_app_hash) = commit_info.app_hash {
            if commit_app_hash != committed_app_hash {
                validation_result.add_error(AbciError::WrongFinalizeBlockReceived(format!(
                    "received a block for h: {} r: {} whose commit signs the app hash {}, but its state after the random draws is {}",
                    height,
                    round,
                    hex::encode(commit_app_hash),
                    hex::encode(committed_app_hash),
                )));
                return Ok(validation_result.into());
            }

            // The precommits sign the block id, whose state id must be the header's with the
            // app hash after the draws: what binds that app hash to the commit's signature.
            // Same justification as above: only a consensus version 3 commit carries an app
            // hash, so this never runs before protocol version 17.
            let signed_state_id = StateId {
                height: block_header.height,
                app_hash: commit_app_hash.to_vec(),
                app_version: block_header.version.app,
                core_chain_locked_height: block_header.core_chain_locked_height,
                time: block_header
                    .time
                    .to_millis()
                    .map_err(|e| AbciError::BadRequest(format!("invalid block time: {}", e)))?,
            }
            .calculate_msg_hash(&block_header.chain_id, height as i64, round as i32)
            .map_err(AbciError::from)?;
            if signed_state_id.as_slice() != block_id.state_id.as_slice() {
                validation_result.add_error(AbciError::WrongFinalizeBlockReceived(format!(
                    "received a block for h: {} r: {} whose block id carries the state id {}, but the header's state id with the app hash {} the commit signs hashes to {}",
                    height,
                    round,
                    hex::encode(block_id.state_id),
                    hex::encode(commit_app_hash),
                    hex::encode(&signed_state_id),
                )));
                return Ok(validation_result.into());
            }
        }

        let last_committed_state = self.state.load();
        let current_quorum_hash = last_committed_state
            .current_validator_set_quorum_hash()
            .into();

        if current_quorum_hash != commit_info.quorum_hash {
            validation_result.add_error(AbciError::WrongFinalizeBlockReceived(format!(
                "received a block for h: {} r: {} with validator set quorum hash {} expected current validator set quorum hash is {}",
                height, round, hex::encode(commit_info.quorum_hash), hex::encode(block_platform_state.current_validator_set_quorum_hash())
            )));
            return Ok(validation_result.into());
        }

        // Verify votes extensions
        // We don't need to verify votes extension signatures once again after tenderdash
        // here, because we will do it bellow broadcasting withdrawal transactions.
        // The sendrawtransaction RPC method returns an error if quorum signature is invalid
        let expected_withdrawal_transactions =
            block_execution_context.unsigned_withdrawal_transactions();

        let Some(transaction_to_extension_matches) = expected_withdrawal_transactions
            .verify_and_match_with_vote_extensions(&commit_info.threshold_vote_extensions)
        else {
            validation_result.add_error(AbciError::VoteExtensionMismatchReceived {
                got: commit_info.threshold_vote_extensions,
                expected: (&expected_withdrawal_transactions.clone()).into(),
            });

            return Ok(validation_result.into());
        };

        #[cfg(debug_assertions)]
        phases.end_phase("verify_and_match_with_vote_extensions");

        // Verify commit

        // In production this will always be true
        #[cfg(not(feature = "testing-config"))]
        let verify_commit_signature = true;

        #[cfg(feature = "testing-config")]
        let verify_commit_signature = self
            .config
            .testing_configs
            .block_commit_signature_verification;

        if verify_commit_signature {
            let quorum_public_key = last_committed_state
                .current_validator_set()?
                .threshold_public_key();
            let quorum_type = self.config.validator_set.quorum_type;
            // TODO: We already had commit in the function above, why do we need to create it again with clone?
            let commit = Commit::new_from_cleaned(
                commit_info.clone(),
                block_id,
                height,
                quorum_type,
                &block_header.chain_id,
                platform_version,
            )?;
            let validation_result =
                commit.verify_signature(&commit_info.block_signature, quorum_public_key);

            if !validation_result.is_valid() {
                return Ok(validation_result.into());
            }
        }

        #[cfg(debug_assertions)]
        phases.end_phase_if(verify_commit_signature, "verify_commit_signature");

        if height == self.config.abci.genesis_height {
            self.drive
                .set_genesis_time(block_state_info.block_time_ms());
        }

        let mut to_commit_block_info: BlockInfo = block_state_info.to_block_info(
            Epoch::new(epoch_info.current_epoch_index())
                .expect("current epoch info should be in range"),
        );

        to_commit_block_info.time_ms = block_header
            .time
            .to_millis()
            .map_err(|e| AbciError::BadRequest(format!("invalid block time: {}", e)))?;

        to_commit_block_info.core_height = block_header.core_chain_locked_height;
        let block_time_ms = to_commit_block_info.time_ms;

        let broadcast_withdrawals = !transaction_to_extension_matches.is_empty();
        if broadcast_withdrawals {
            self.append_signatures_and_broadcast_withdrawal_transactions(
                transaction_to_extension_matches,
                platform_version,
            )?;
        }

        #[cfg(debug_assertions)]
        phases.end_phase_if(
            broadcast_withdrawals,
            "append_signatures_and_broadcast_withdrawal_transactions",
        );

        // Update platform (drive abci) state

        // The committed state's root, so the next proposal finds it on disk
        let extended_block_info = ExtendedBlockInfoV0 {
            basic_info: to_commit_block_info,
            app_hash: committed_app_hash,
            quorum_hash: current_quorum_hash,
            block_id_hash,
            proposer_pro_tx_hash: block_header.proposer_pro_tx_hash,
            signature: commit_info.block_signature,
            round,
        }
        .into();

        self.update_drive_cache(&block_execution_context, platform_version)?;

        #[cfg(debug_assertions)]
        phases.end_phase("update_drive_cache");

        // Check if we should create a checkpoint (must be done before consuming block_execution_context)
        let checkpoint_needed =
            self.should_checkpoint(&block_execution_context, platform_version)?;

        let block_platform_state = block_execution_context.block_platform_state_owned();

        // Whether the emergency switch that stops transfers to Core is paused or off in this
        // block, read before the state is handed over: the hint below needs it.
        let transfers_to_core_stopped = block_platform_state
            .emergency_switch_blocks_at(EmergencySwitch::StopTransfersToCore, block_time_ms);

        self.update_state_cache(
            extended_block_info,
            block_platform_state,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("update_state_cache");

        // Gather some metrics
        crate::metrics::abci_last_block_time(block_header.time.seconds as u64);
        crate::metrics::abci_last_platform_height(height);
        crate::metrics::abci_last_finalized_round(round);

        // Withdrawal transactions pooled in this block (or left over from a backlog) wait for
        // the next block to sign them. Ask Tenderdash for that block right away instead of
        // after the empty-block interval. Added in place to this shipped generation: the read
        // is unbilled and only sets a hint for Tenderdash, so it changes no fee, state or app
        // hash at any protocol version.
        //
        // While the emergency switch that stops transfers to Core is paused or off, the next
        // block signs nothing however many transactions wait, so there is nothing to hurry
        // for: without this the hint would be given on every block for as long as the pause
        // lasts. No switch exists before protocol version 16, where this is always false.
        let propose_next_block_immediately = !transfers_to_core_stopped
            && self.has_pending_withdrawal_work(Some(transaction), platform_version)?;

        Ok(block_execution_outcome::v0::BlockFinalizationOutcome {
            validation_result,
            checkpoint_needed: checkpoint_needed.is_some(),
            propose_next_block_immediately,
        })
    }
}
