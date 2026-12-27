use dpp::block::epoch::Epoch;

use dpp::validation::ValidationResult;

use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

use crate::abci::AbciError;
use crate::error::execution::ExecutionError;

use crate::error::Error;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0Getters, BlockExecutionContextV0MutableGetters,
};
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::execution::types::block_fees::v0::BlockFeesV0;
use crate::execution::types::block_state_info::v0::{
    BlockStateInfoV0Getters, BlockStateInfoV0Methods, BlockStateInfoV0Setters,
};
use crate::execution::types::{block_execution_context, block_state_info};
use crate::metrics::HistogramTiming;
use crate::platform_types::block_execution_outcome;
use crate::platform_types::block_proposal;
use crate::platform_types::epoch_info::v0::{EpochInfoV0Getters, EpochInfoV0Methods};
use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::verify_chain_lock_result::v0::VerifyChainLockResult;
use crate::rpc::core::CoreRPCLike;
use dpp::reduced_platform_state::v0::ReducedBlockInfoV0;
use prost::Message;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Runs a block proposal, either from process proposal or prepare proposal.
    ///
    /// This function takes a `BlockProposal` and a `Transaction` as input and processes the block
    /// proposal. It first validates the block proposal and then processes raw state transitions,
    /// withdrawal transactions, and block fees. It also updates the validator set.
    ///
    /// Generation 2 (protocol version 17, state sync) runs the witness checks of generation 1
    /// and then the steps of generation 0, with three changes, all just before the root hash:
    /// the validator set update moves there from after it, the block's consensus parameter
    /// update is computed there instead of in the handler, and the reduced platform state,
    /// which holds the result of both, is written to GroveDB so the app hash covers it.
    ///
    /// # Arguments
    ///
    /// * `block_proposal` - The block proposal to be processed.
    /// * `known_from_us` - Do we know that we made this block proposal?.
    /// * `transaction` - The transaction associated with the block proposal.
    ///
    /// # Returns
    ///
    /// * `Result<ValidationResult<BlockExecutionOutcome, Error>, Error>` - If the block proposal is
    ///   successfully processed, it returns a `ValidationResult` containing the `BlockExecutionOutcome`.
    ///   If the block proposal processing fails, it returns an `Error`. Consensus errors are returned
    ///   in the `ValidationResult`, while critical system errors are returned in the `Result`.
    ///
    /// # Errors
    ///
    /// This function may return an `Error` variant if there is a problem with processing the block
    /// proposal, updating the core info, processing raw state transitions, or processing block fees.
    ///
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_block_proposal_v2(
        &self,
        mut block_proposal: block_proposal::v0::BlockProposal,
        known_from_us: bool,
        epoch_info: EpochInfo,
        transaction: &Transaction,
        last_committed_platform_state: &PlatformState,
        mut block_platform_state: PlatformState,
        last_committed_platform_version: &PlatformVersion,
        platform_version: &'static PlatformVersion,
        timer: Option<&HistogramTiming>,
    ) -> Result<ValidationResult<block_execution_outcome::v0::BlockExecutionOutcome, Error>, Error>
    {
        // The witness checks of generation 1, unchanged.
        if let Some(rejection) = self.prepare_and_validate_proposal_witnesses_v2(
            &mut block_proposal,
            known_from_us,
            last_committed_platform_state,
            transaction,
            last_committed_platform_version,
        )? {
            return Ok(rejection);
        }

        #[cfg(debug_assertions)]
        let mut phases = crate::perf::PhaseTimer::new("run_block_proposal");

        tracing::trace!(
            method = "run_block_proposal_v2",
            ?block_proposal,
            ?epoch_info,
            "Running a block proposal for height: {}, round: {}",
            block_proposal.height,
            block_proposal.round,
        );

        // Run block proposal determines version by itself based on the previous
        // state and block time.
        // It should provide correct version on prepare proposal to block header
        // and validate it on process proposal.
        // If version set to 0 (default number value) it means we are on prepare proposal,
        // so there is no need for validation.
        if !known_from_us
            && block_proposal.consensus_versions.app != platform_version.protocol_version as u64
        {
            return Ok(ValidationResult::new_with_error(
                AbciError::BadRequest(format!(
                    "received a block proposal with protocol version {}, expected: {}",
                    block_proposal.consensus_versions.app, platform_version.protocol_version
                ))
                .into(),
            ));
        }

        let last_block_time_ms = last_committed_platform_state.last_committed_block_time_ms();
        let last_block_height = last_committed_platform_state.last_committed_known_block_height_or(
            self.config.abci.genesis_height.saturating_sub(1),
        );
        let last_block_core_height = last_committed_platform_state
            .last_committed_known_core_height_or(self.config.abci.genesis_core_height);

        // Init block execution context
        let block_state_info = block_state_info::v0::BlockStateInfoV0::from_block_proposal(
            &block_proposal,
            last_block_time_ms,
        );

        // First let's check that this is the follower to a previous block
        if !block_state_info.next_block_to(last_block_height, last_block_core_height)? {
            // we are on the wrong height or round
            return Ok(ValidationResult::new_with_error(AbciError::WrongBlockReceived(format!(
                "received a block proposal for height: {} core height: {}, current height: {} core height: {}",
                block_state_info.height, block_state_info.core_chain_locked_height, last_block_height, last_block_core_height
            )).into()));
        }

        // destructure the block proposal
        let block_proposal::v0::BlockProposal {
            core_chain_locked_height,
            core_chain_lock_update,
            proposed_app_version,
            proposer_pro_tx_hash,
            validator_set_quorum_hash,
            raw_state_transitions,
            ..
        } = block_proposal;

        let block_info = block_state_info.to_block_info(
            Epoch::new(epoch_info.current_epoch_index())
                .expect("current epoch index should be in range"),
        );

        if epoch_info.is_epoch_change_but_not_genesis() {
            tracing::info!(
                epoch_index = epoch_info.current_epoch_index(),
                "epoch change occurring from epoch {} to epoch {}",
                epoch_info
                    .previous_epoch_index()
                    .expect("must be set since we aren't on genesis"),
                epoch_info.current_epoch_index(),
            );
        }

        // Update block platform state with current and next epoch protocol versions
        // if it was proposed
        // This is happening only on epoch change
        self.upgrade_protocol_version_on_epoch_change(
            &block_info,
            &epoch_info,
            last_committed_platform_state,
            &mut block_platform_state,
            transaction,
            platform_version,
        )?;

        // The version tally only runs on the first block of an epoch.
        #[cfg(debug_assertions)]
        phases.end_phase_if(
            epoch_info.is_epoch_change_but_not_genesis(),
            "upgrade_protocol_version_on_epoch_change",
        );

        // If there is a core chain lock update, we should start by verifying it
        if let Some(core_chain_lock_update) = core_chain_lock_update.as_ref() {
            if !known_from_us {
                let verification_result = self.verify_chain_lock(
                    block_state_info.round, // only logged: no generation verifies differently in a later round
                    &block_platform_state,
                    core_chain_lock_update,
                    true, // if it's not known from us, then we should try submitting it
                    platform_version,
                );

                let VerifyChainLockResult {
                    chain_lock_signature_is_deserializable,
                    found_valid_locally,
                    found_valid_by_core,
                    core_is_synced,
                } = match verification_result {
                    Ok(verification_result) => verification_result,
                    Err(Error::Execution(e)) => {
                        // This will happen only if an internal version error
                        return Err(Error::Execution(e));
                    }
                    Err(e) => {
                        // This will happen only if a core rpc error
                        return Ok(ValidationResult::new_with_error(
                            AbciError::InvalidChainLock(e.to_string()).into(),
                        ));
                    }
                };

                if !chain_lock_signature_is_deserializable {
                    return Ok(ValidationResult::new_with_error(
                        AbciError::InvalidChainLock(format!(
                            "received a chain lock for height {} that has a signature that can not be deserialized {:?}",
                            block_info.height, core_chain_lock_update,
                        ))
                            .into(),
                    ));
                }

                if let Some(found_valid_locally) = found_valid_locally {
                    // This means we are able to check if the chain lock is valid
                    if !found_valid_locally {
                        // The signature was not valid
                        return Ok(ValidationResult::new_with_error(
                            AbciError::InvalidChainLock(format!(
                                "received a chain lock for height {} that we figured out was invalid based on platform state {:?}",
                                block_info.height, core_chain_lock_update,
                            ))
                                .into(),
                        ));
                    }
                }

                if let Some(found_valid_by_core) = found_valid_by_core {
                    // This means we asked core if the chain lock was valid
                    if !found_valid_by_core {
                        // Core said it wasn't valid
                        return Ok(ValidationResult::new_with_error(
                            AbciError::InvalidChainLock(format!(
                                "received a chain lock for height {} that is invalid based on a core request {:?}",
                                block_info.height, core_chain_lock_update,
                            ))
                                .into(),
                        ));
                    }
                }

                if let Some(core_is_synced) = core_is_synced {
                    // Core is just not synced
                    if !core_is_synced {
                        // The submission was not accepted by core
                        return Ok(ValidationResult::new_with_error(
                            AbciError::ChainLockedBlockNotKnownByCore(format!(
                                "received a chain lock for height {} that we could not accept because core is not synced {:?}",
                                block_info.height, core_chain_lock_update,
                            ))
                                .into(),
                        ));
                    }
                }
            }
        }

        // The verification only runs for a chain lock we did not propose ourselves.
        #[cfg(debug_assertions)]
        phases.end_phase_if(
            core_chain_lock_update.is_some() && !known_from_us,
            "verify_chain_lock",
        );

        // Mirrors the early return in `update_core_info`: the masternode list and quorums
        // are only updated when the block advances the Core height.
        #[cfg(debug_assertions)]
        let core_info_update_needed =
            block_platform_state.last_committed_core_height() != core_chain_locked_height;

        // Update the masternode list and create masternode identities and also update the active quorums
        self.update_core_info(
            Some(last_committed_platform_state),
            &mut block_platform_state,
            core_chain_locked_height,
            false,
            &block_info,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase_if(core_info_update_needed, "update_core_info");

        // Update the validator proposed app version
        // It should be called after protocol version upgrade
        self.drive
            .update_validator_proposed_app_version(
                proposer_pro_tx_hash,
                proposed_app_version as u32,
                Some(transaction),
                &platform_version.drive,
            )
            .map_err(|e| {
                Error::Execution(ExecutionError::UpdateValidatorProposedAppVersionError(e))
            })?; // This is a system error

        #[cfg(debug_assertions)]
        phases.end_phase("update_validator_proposed_app_version");

        // Advance the emergency switches from the share of the evonodes that have each one
        // flipped, against the masternode list `update_core_info` just brought up to date and
        // before anything a switch gates: the withdrawal steps and the state transitions of
        // this block.
        //
        // Every protocol version selects this generation, so the call has to be inert at the
        // ones that predate the switches, and it is: `evaluate_emergency_switches` is an
        // optional versioned method, and its dispatcher returns `Ok(())` without reading or
        // writing state when the feature version is `None`, which is what every
        // `DRIVE_ABCI_METHOD_VERSIONS_V*` below protocol version 16 sets it to.
        self.evaluate_emergency_switches(
            &mut block_platform_state,
            &block_info,
            Some(transaction),
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("evaluate_emergency_switches");

        // Rebroadcast expired withdrawals if they exist
        // We do that before we mark withdrawals as expired
        // to rebroadcast them on the next block but not the same
        // one
        // TODO: It must be also only on core height change
        self.rebroadcast_expired_withdrawal_documents(
            &block_info,
            last_committed_platform_state,
            &block_platform_state,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("rebroadcast_expired_withdrawal_documents");

        // Mark all previously broadcasted and chainlocked withdrawals as complete
        // only when we are on a new core height
        let core_height_advanced =
            block_state_info.core_chain_locked_height() != last_block_core_height;
        if core_height_advanced {
            self.update_broadcasted_withdrawal_statuses(
                &block_info,
                transaction,
                platform_version,
            )?;
        }

        #[cfg(debug_assertions)]
        phases.end_phase_if(
            core_height_advanced,
            "update_broadcasted_withdrawal_statuses",
        );

        // Preparing withdrawal transactions for signing and broadcasting
        // To process withdrawals we need to dequeue untiled transactions from the withdrawal transactions queue
        // Untiled transactions then converted to unsigned transactions, appending current block information
        // required for signature verification (core height and quorum hash)
        // Then we save unsigned transaction bytes to block execution context
        // to be signed (on extend_vote), verified (on verify_vote) and broadcasted (on finalize_block)
        // Also, the dequeued untiled transaction added to the broadcasted transaction queue to for further
        // resigning in case of failures.
        let unsigned_withdrawal_transaction_bytes = self
            .dequeue_and_build_unsigned_withdrawal_transactions(
                validator_set_quorum_hash,
                &block_info,
                &block_platform_state,
                Some(transaction),
                platform_version,
            )?;

        #[cfg(debug_assertions)]
        phases.end_phase("dequeue_and_build_unsigned_withdrawal_transactions");

        // Run all dao platform events, such as vote tallying and distribution of contested documents
        // This must be done before state transition processing
        // Otherwise we would expect a proof after a successful vote that has since been cleaned up.
        self.run_dao_platform_events(
            &block_info,
            last_committed_platform_state,
            &block_platform_state,
            Some(transaction),
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("run_dao_platform_events");

        // Process transactions
        let state_transitions_result = self.process_raw_state_transitions(
            raw_state_transitions,
            &block_platform_state,
            &block_info,
            transaction,
            platform_version,
            known_from_us,
            timer,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("process_raw_state_transitions");

        // Store the address balances to recent block storage
        self.store_address_balances_to_recent_block_storage(
            &state_transitions_result.address_balances_updated,
            &block_info,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("store_address_balances_to_recent_block_storage");

        // Clean up expired compacted address balance entries
        self.cleanup_recent_block_storage_address_balances(
            &block_info,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("cleanup_recent_block_storage_address_balances");

        // Delete documents whose time to live has passed: after the block's state transitions,
        // so every transition of the block still saw them, and before fees are processed and
        // the app hash is taken. Added in place in this shipped generation: `expire_documents`
        // is `None` in the method tables of every protocol version before 14, where the call
        // returns without reading or writing anything.
        self.expire_documents(&block_info, transaction, platform_version)?;

        #[cfg(debug_assertions)]
        phases.end_phase("expire_documents");

        // Record shielded pool anchor if the commitment tree changed this block.
        // This stores block_height → anchor_bytes so shielded transactions can
        // reference a recent anchor for spend authorization.
        self.record_shielded_pool_anchor_if_changed(
            block_proposal.height,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("record_shielded_pool_anchor_if_changed");

        // Prune anchors older than the configured retention depth
        self.prune_shielded_pool_anchors(block_proposal.height, transaction, platform_version)?;

        #[cfg(debug_assertions)]
        phases.end_phase("prune_shielded_pool_anchors");
        // Token shielded pools: record the new anchor of every pool this block wrote to and
        // prune that pool's stale anchors (touch-driven, so untouched pools cost nothing).
        //
        // Every protocol version selects this generation, so the call has to be inert at the ones
        // that predate token pools, and it is: `record_token_shielded_pool_anchors` is an
        // optional versioned method, and its dispatcher returns `Ok(())` without reading or
        // writing state when the feature version is `None`, which is what every
        // `DRIVE_ABCI_METHOD_VERSIONS_V*` below the token pool protocol version sets it to.
        self.record_token_shielded_pool_anchors(
            state_transitions_result.token_shielded_pools_touched(),
            block_proposal.height,
            transaction,
            platform_version,
        )?;

        // Pool withdrawals into transactions queue

        // Takes queued withdrawals, creates untiled withdrawal transaction payload, saves them to queue
        // Corresponding withdrawal documents are changed from queued to pooled
        self.pool_withdrawals_into_transactions_queue(
            &block_info,
            last_committed_platform_state,
            &block_platform_state,
            Some(transaction),
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("pool_withdrawals_into_transactions_queue");

        // Cleans up the expired locks for withdrawal amounts
        // to update daily withdrawal limit
        // This is for example when we make a withdrawal for 30 Dash
        // But we can only withdraw 1000 Dash a day
        // after the withdrawal we should only be able to withdraw 970 Dash
        // But 24 hours later that locked 30 comes back
        self.clean_up_expired_locks_of_withdrawal_amounts(
            &block_info,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("clean_up_expired_locks_of_withdrawal_amounts");

        // Create a new block execution context

        let mut block_execution_context: BlockExecutionContext =
            block_execution_context::v0::BlockExecutionContextV0 {
                block_state_info: block_state_info.into(),
                epoch_info,
                unsigned_withdrawal_transactions: unsigned_withdrawal_transaction_bytes,
                block_address_balance_changes: std::collections::BTreeMap::new(),
                block_platform_state,
                proposer_results: None,
                // Staged by the consensus parameter update below.
                consensus_params_record: None,
            }
            .into();

        // while we have the state transitions executed, we now need to process the block fees
        let block_fees_v0: BlockFeesV0 = state_transitions_result.aggregated_fees().clone().into();

        // Process fees
        let processed_block_fees = self.process_block_fees_and_validate_sum_trees(
            &block_execution_context,
            block_fees_v0.into(),
            transaction,
            platform_version,
        )?;

        tracing::debug!(block_fees = ?processed_block_fees, "block fees are processed");

        #[cfg(debug_assertions)]
        phases.end_phase("process_block_fees_and_validate_sum_trees");

        // Record the credits this block minted into Platform (asset locks funding state
        // transitions, epoch Core rewards) as a credit inflow: the daily withdrawal limit adds
        // inflows younger than its day-old base to the daily maximum, so it limits net outflow.
        // A system event, so nobody pays fees for the write.
        self.record_credit_inflows_for_withdrawals(
            state_transitions_result
                .credit_mints()
                .saturating_add(processed_block_fees.credit_mints),
            &block_info,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("record_credit_inflows_for_withdrawals");

        // Record the total credits in Platform if this block changed it: the daily withdrawal
        // limit is a share of the total credits Platform held a day ago, read from this history.
        // This runs after fees and epoch rewards, the last things in a block that can move the
        // total, and before the app hash so the entry is part of this block's state.
        self.record_total_credits_history_for_withdrawals(
            &block_info,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("record_total_credits_history_for_withdrawals");

        // State sync, part 1: the validator set update runs before the root hash, where
        // generation 0 runs it after. It changes only the block platform state, never
        // GroveDB, and it reads the committed state for the rotation, so moving it changes
        // neither the root hash nor its outcome. The reduced state below needs the next
        // validator set quorum hash it sets. The member key shares it may fill in are local
        // to this node and are not part of the reduced state.
        let validator_set_update = self.validator_set_update(
            block_proposal.proposer_pro_tx_hash,
            last_committed_platform_state,
            &mut block_execution_context,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("validator_set_update");

        // State sync, part 2: the block's consensus parameter update, computed here and not
        // in the handler, with the handler's inputs: the committed version, the block's
        // version, the epoch info and the record read through the block's transaction. The
        // handler sends Tenderdash this result and does not compute it again.
        let consensus_params_update = self.consensus_params_update(
            last_committed_platform_version,
            &mut block_execution_context,
            transaction,
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("consensus_params_update");

        // The record in force after this block: the one this block stages, else the committed
        // one, else none. The committed record is in aux storage, which a snapshot does not
        // carry, so it travels in the reduced state, as the protobuf bytes the aux record
        // holds. It is decoded and encoded again, so equal records give equal bytes.
        let consensus_params_record = match block_execution_context.consensus_params_record() {
            Some(record) => Some(record.encode_to_vec()),
            None => self
                .fetch_consensus_params(Some(transaction), platform_version)?
                .map(|record| record.encode_to_vec()),
        };

        // State sync, part 3: the reduced platform state, written just before the root hash
        // so the app hash covers it. A node restored from a snapshot rebuilds its platform
        // state from it. Only fields the block header fixes go in: a later round of the same
        // height must give the same app hash, so the round, the app hash, the block id hash
        // and the signature stay out.
        let reduced_platform_state = block_execution_context
            .block_platform_state()
            .to_reduced_platform_state(
                Some(ReducedBlockInfoV0 {
                    basic_info: block_info,
                    quorum_hash: validator_set_quorum_hash.into(),
                    proposer_pro_tx_hash: proposer_pro_tx_hash.into(),
                }),
                core_chain_locked_height,
                consensus_params_record,
            );

        self.store_reduced_platform_state(
            &reduced_platform_state,
            Some(transaction),
            platform_version,
        )?;

        #[cfg(debug_assertions)]
        phases.end_phase("store_reduced_platform_state");

        // End of the state sync changes.
        let root_hash = self
            .drive
            .grove
            .root_hash(Some(transaction), &platform_version.drive.grove_version)
            .unwrap()
            .map_err(|e| Error::Drive(drive::error::Error::from(e)))?; //GroveDb errors are system errors

        block_execution_context
            .block_state_info_mut()
            .set_app_hash(Some(root_hash));

        #[cfg(debug_assertions)]
        phases.end_phase("root_hash");

        if tracing::enabled!(tracing::Level::TRACE) {
            tracing::trace!(
                method = "run_block_proposal_v2",
                app_hash = hex::encode(root_hash),
                block_hash = hex::encode(block_proposal.block_hash.unwrap_or_default()),
                platform_state_fingerprint = hex::encode(
                    block_execution_context
                        .block_platform_state()
                        .fingerprint()?
                ),
                "Block proposal executed successfully",
            );
        }

        Ok(ValidationResult::new_with_data(
            block_execution_outcome::v0::BlockExecutionOutcome {
                app_hash: root_hash,
                state_transitions_result,
                validator_set_update,
                platform_version,
                block_execution_context,
                consensus_params_update: Some(consensus_params_update),
            },
        ))
    }

    /// The witness checks of generation 1, copied so that generation stays as it is.
    fn prepare_and_validate_proposal_witnesses_v2(
        &self,
        block_proposal: &mut block_proposal::v0::BlockProposal,
        known_from_us: bool,
        platform_state: &PlatformState,
        transaction: &Transaction,
        last_committed_platform_version: &PlatformVersion,
    ) -> Result<
        Option<ValidationResult<block_execution_outcome::v0::BlockExecutionOutcome, Error>>,
        Error,
    > {
        // Activation is based on the committed version, even when this block
        // upgrades. Legacy proposals carry no sidecar and skip the record read.
        let inputs = &mut block_proposal.raw_state_transitions;
        if platform_state.split_form_active_at_height(block_proposal.height)? {
            let limit = if inputs.has_envelope() {
                self.effective_max_witness_bytes(
                    Some(transaction),
                    last_committed_platform_version,
                )?
            } else {
                0
            };
            if known_from_us {
                inputs.budget = inputs.budget.min(limit);
            } else if !inputs.valid_sidecar(limit) {
                return Ok(Some(ValidationResult::new_with_error(
                    AbciError::BadRequest("invalid proposal witness sidecar".to_string()).into(),
                )));
            }
        } else if !known_from_us
            && (inputs.witnesses.is_some_and(|entries| {
                !entries.is_empty()
                    && (entries.len() != inputs.txs.len() || entries.iter().any(|w| !w.is_empty()))
            }) || inputs.has_envelope())
        {
            // On the upgrade block itself the split decoder is selected, but
            // split envelopes and witnesses become valid only at the next height.
            return Ok(Some(ValidationResult::new_with_error(
                AbciError::BadRequest("witnesses are not active at this height".to_string()).into(),
            )));
        }

        Ok(None)
    }
}
