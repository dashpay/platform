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
//! Every protocol version selects the loop this serves, and it is inert before 17: the limit is
//! `None` there, and nothing is counted or collected.

use crate::abci::block_seed::SEEDS_REACH_BLOCKS;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::StateTransition;
use dpp::version::consensus_versions::TENDERDASH_CONSENSUS_VERSION_WITH_BLOCK_SEEDS;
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

/// The most draw work the block of `block_platform_state` may ask the next one for; `None`
/// before protocol version 17, where no document type draws a value.
///
/// It is none at all when the next block could not carry the seed the values are drawn from:
/// this build does not pass seeds on ([`SEEDS_REACH_BLOCKS`]), the block runs under a Tenderdash
/// consensus version without seeds, as the block switching to protocol version 17 does, or it
/// hands the chain over to another quorum, and the one that would have to make its seed is no
/// longer there to.
pub(super) fn random_draw_work_limit(
    block_platform_state: &PlatformState,
    platform_version: &PlatformVersion,
) -> Result<Option<u32>, Error> {
    draw_work_limit_when(SEEDS_REACH_BLOCKS, block_platform_state, platform_version)
}

fn draw_work_limit_when(
    seeds_reach_blocks: bool,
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
        .consensus
        .tenderdash_consensus_version
        >= TENDERDASH_CONSENSUS_VERSION_WITH_BLOCK_SEEDS;
    let hands_over = block_platform_state
        .next_validator_set_quorum_hash()
        .is_some_and(|next| next != block_platform_state.current_validator_set_quorum_hash());
    Ok(Some(
        if seeds_reach_blocks && carries_seeds && !hands_over {
            limit
        } else {
            0
        },
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;

    /// The next block could not carry the seed, and the chain would stop there.
    #[test]
    fn should_admit_no_draw_work_in_a_build_that_passes_no_seeds_on() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let state = platform.state.load();
        let limit = platform_version
            .system_limits
            .max_random_draw_work_per_block;
        assert_eq!(limit, Some(128));
        for (seeds_reach_blocks, expected) in [(true, limit), (false, Some(0))] {
            assert_eq!(
                draw_work_limit_when(seeds_reach_blocks, &state, platform_version)
                    .expect("expected a limit"),
                expected
            );
        }
        // This build passes them on
        assert_eq!(
            random_draw_work_limit(&state, platform_version).expect("expected a limit"),
            limit
        );
    }
}
