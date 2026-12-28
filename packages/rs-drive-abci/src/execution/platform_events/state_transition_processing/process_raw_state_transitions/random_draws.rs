//! What the state transitions of a block may ask its random seed for (protocol version 17).
//!
//! The next block draws the values, in work it does before anything else, so a block may only ask
//! for so much of it (`SystemLimits::max_random_draw_work_per_block`). The work of a transition
//! is counted before it is executed, from the transition and the document types as the open
//! block transaction holds them, the contracts created earlier in the block included. A proposer
//! leaves a transition that does not fit out of its block without executing it, since what an
//! execution wrote is not undone for a transition kept for later. A validator counts the same at
//! the same point, so it refuses exactly the blocks an honest proposer never builds.
//!
//! A block may ask for so much work and no more. A transition that asks for more than that by itself
//! could never be executed, so it is refused as invalid at the same point, and by check tx
//! ([`RandomDraws::refusal`]).
//!
//! Both generations of the loop count so. It is inert before protocol version 17: the limit is
//! `None` there, and nothing is counted or collected.

use crate::abci::block_seed::seeds_reach_blocks;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::consensus::basic::document::RandomDrawWorkExceededError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::document::draw_random_document_properties::RandomDocumentRequest;
use drive::grovedb::TransactionArg;

/// The documents a state transition creates with values to draw at random, in the order of its
/// transitions, and the work their draw takes.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::execution) struct RandomDraws {
    pub(in crate::execution) requests: Vec<RandomDocumentRequest>,
    pub(in crate::execution) work: u32,
}

impl RandomDraws {
    /// Why no block can hold these draws, however empty it is.
    pub(in crate::execution) fn refusal(
        &self,
        platform_version: &PlatformVersion,
    ) -> Option<ConsensusError> {
        let limits = &platform_version.system_limits;
        let most = limits.max_random_draw_work_per_block?;
        (self.work > most).then(|| RandomDrawWorkExceededError::new(self.work, most).into())
    }
}

/// The most draw work the block of `block_platform_state` may ask the next one for; `None`
/// before protocol version 17, where no document type draws a value.
///
/// It is none at all when the next block could not carry the seed the values are drawn from:
/// this build does not pass seeds on ([`seeds_reach_blocks`]), the block runs under the
/// Tenderdash consensus parameters of a version without seeds, as the block switching to
/// protocol version 17 does, or it hands the chain over to another quorum, and the one that
/// would have to make its seed is no longer there to.
pub(super) fn random_draw_work_limit(
    block_platform_state: &PlatformState,
    platform_version: &PlatformVersion,
) -> Result<Option<u32>, Error> {
    let Some(limit) = platform_version
        .system_limits
        .max_random_draw_work_per_block
    else {
        return Ok(None);
    };
    let carries_seeds = block_platform_state
        .tenderdash_consensus_platform_version()?
        .drive_abci
        .methods
        .block_start
        .draw_pending_random_requests
        .is_some();
    let hands_over = block_platform_state
        .next_validator_set_quorum_hash()
        .is_some_and(|next| next != block_platform_state.current_validator_set_quorum_hash());
    let can_be_drawn = seeds_reach_blocks() && carries_seeds && !hands_over;
    Ok(Some(if can_be_drawn { limit } else { 0 }))
}

impl<C> Platform<C> {
    /// What `state_transition` asks the block's random seed for if it executes. A create whose
    /// contract or document type does not exist asks for nothing: it is refused.
    ///
    /// Without a transaction, as check tx asks, the contracts are those of the committed state,
    /// and what is read is not cached.
    pub(in crate::execution) fn random_draws_of(
        &self,
        state_transition: &StateTransition,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<RandomDraws, Error> {
        let mut draws = RandomDraws::default();
        let StateTransition::Batch(batch) = state_transition else {
            return Ok(draws);
        };
        for transition in batch.transitions_iter() {
            let BatchedTransitionRef::Document(create @ DocumentTransition::Create(_)) = transition
            else {
                continue;
            };
            let base = create.base();
            let Some(contract) = self.drive.get_contract_with_fetch_info(
                base.data_contract_id().to_buffer(),
                transaction.is_some(),
                transaction,
                platform_version,
            )?
            else {
                continue;
            };
            let work = contract
                .contract
                .document_type_optional_for_name(base.document_type_name())
                .map_or(0, |document_type| document_type.random_draw_work());
            if work > 0 {
                draws.work = draws.work.saturating_add(work);
                draws.requests.push(RandomDocumentRequest {
                    contract_id: base.data_contract_id(),
                    document_type_name: base.document_type_name().clone(),
                    document_id: base.id(),
                });
            }
        }
        Ok(draws)
    }
}
