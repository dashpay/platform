use crate::error::Error;
use drive_contracts::profile::limits;
use crate::execution::validation::state_transition::state_transitions::masternode_vote::transform_into_action::v0::voting_masternode_v0;
use crate::execution::validation::state_transition::state_transitions::masternode_vote::transform_into_action::v2::MasternodeVoteStateTransitionTransformIntoActionValidationV2;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::smart_contract::{
    ContractPollNotFoundError, ContractPollVoterNotEvonodeError,
    ContractVoteChangeLimitReachedError, ContractVoteUnchangedError,
};
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeType;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::version::PlatformVersion;
use dpp::voting::votes::Vote;
use drive::drive::votes::resolved::votes::resolved_contract_vote::ResolvedContractVote;
use drive::drive::votes::resolved::votes::ResolvedVote;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::identity::masternode_vote::v0::MasternodeVoteTransitionActionV0;
use drive::state_transition_action::identity::masternode_vote::MasternodeVoteTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::masternode_vote) trait MasternodeVoteStateTransitionTransformIntoActionValidationV3
{
    fn transform_into_action_v3<C>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<MasternodeVoteTransitionAction>, Error>;
}

/// One evonode has one vote: this is what the action records as its strength.
const CONTRACT_VOTE_STRENGTH: u8 = 1;

impl MasternodeVoteStateTransitionTransformIntoActionValidationV3 for MasternodeVoteTransition {
    /// Version 3 (protocol version 17) also transforms a vote in a poll about a contract, and
    /// holds it to these rules:
    ///
    /// - the voter is an evonode (a banned evonode may vote; its vote counts for nothing while
    ///   it is banned);
    /// - the poll is open and its time has not run out: a poll about a version ends once the version
    ///   is ready, replaced or cancelled, and may be closed some blocks later;
    /// - the vote changes what the evonode said: it is in favour where the evonode was not, or
    ///   withdraws a vote in favour;
    /// - the evonode has not voted `max_vote_changes` times in the poll already.
    ///
    /// These rules are all there is, so there is nothing to skip for a validation mode. A vote of
    /// another kind transforms through version 2, unchanged.
    fn transform_into_action_v3<C>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<MasternodeVoteTransitionAction>, Error> {
        let Vote::ContractVote(vote) = self.vote() else {
            return self.transform_into_action_v2(
                platform,
                block_info,
                validation_mode,
                tx,
                platform_version,
            );
        };
        let pro_tx_hash = self.pro_tx_hash();
        let poll_id = vote.poll_id();

        let masternode = match voting_masternode_v0(platform, pro_tx_hash) {
            Ok(masternode) => masternode,
            Err(error) => return Ok(ConsensusValidationResult::new_with_error(error)),
        };
        if !matches!(masternode.node_type, MasternodeType::Evo) {
            return Ok(ConsensusValidationResult::new_with_error(
                ContractPollVoterNotEvonodeError::new(pro_tx_hash).into(),
            ));
        }

        let poll = platform
            .drive
            .fetch_contract_poll(poll_id, tx, &mut vec![], platform_version)?
            .filter(|poll| poll.takes_votes_at(block_info.time_ms));
        let Some(poll) = poll else {
            return Ok(ConsensusValidationResult::new_with_error(
                ContractPollNotFoundError::new(poll_id).into(),
            ));
        };

        let previous = platform.drive.fetch_contract_poll_vote(
            poll_id,
            pro_tx_hash,
            tx,
            &mut vec![],
            platform_version,
        )?;
        if previous.is_some_and(|previous| previous.in_favour()) == vote.in_favour() {
            return Ok(ConsensusValidationResult::new_with_error(
                ContractVoteUnchangedError::new(poll_id, pro_tx_hash).into(),
            ));
        }
        let limit = limits(platform_version)?.polls.max_vote_changes;
        if previous.is_some_and(|previous| previous.changes() >= limit) {
            return Ok(ConsensusValidationResult::new_with_error(
                ContractVoteChangeLimitReachedError::new(poll_id, pro_tx_hash, limit).into(),
            ));
        }

        let action = MasternodeVoteTransitionActionV0 {
            pro_tx_hash,
            voter_identity_id: self.voter_identity_id(),
            voting_address: masternode.state.voting_address,
            vote_strength: CONTRACT_VOTE_STRENGTH,
            vote: ResolvedVote::ContractVote(ResolvedContractVote {
                poll_id,
                poll,
                in_favour: vote.in_favour(),
                previous,
            }),
            previous_resource_vote_choice_to_remove: None,
            nonce: self.nonce(),
        }
        .into();

        Ok(ConsensusValidationResult::new_with_data(action))
    }
}
