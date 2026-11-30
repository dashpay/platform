use crate::error::Error;
use crate::execution::validation::state_transition::state_transitions::masternode_vote::transform_into_action::v0::voting_masternode_v0;
use crate::execution::validation::state_transition::state_transitions::masternode_vote::transform_into_action::v1::MasternodeVoteStateTransitionTransformIntoActionValidationV1;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::emergency_switch::emergency_switch_already_off_error::EmergencySwitchAlreadyOffError;
use dpp::consensus::state::emergency_switch::emergency_switch_does_not_exist_error::EmergencySwitchDoesNotExistError;
use dpp::consensus::state::emergency_switch::emergency_switch_flip_change_limit_reached_error::EmergencySwitchFlipChangeLimitReachedError;
use dpp::consensus::state::emergency_switch::emergency_switch_flip_unchanged_error::EmergencySwitchFlipUnchangedError;
use dpp::consensus::state::emergency_switch::emergency_switch_flip_withdrawal_while_paused_error::EmergencySwitchFlipWithdrawalWhilePausedError;
use dpp::consensus::state::emergency_switch::emergency_switch_voter_not_evonode_error::EmergencySwitchVoterNotEvonodeError;
use dpp::consensus::ConsensusError;
use dpp::dashcore_rpc::dashcore_rpc_json::MasternodeType;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::version::PlatformVersion;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::Vote;
use drive::drive::votes::resolved::votes::resolved_emergency_switch_vote::ResolvedEmergencySwitchVote;
use drive::drive::votes::resolved::votes::ResolvedVote;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::identity::masternode_vote::v0::MasternodeVoteTransitionActionV0;
use drive::state_transition_action::identity::masternode_vote::MasternodeVoteTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::masternode_vote) trait MasternodeVoteStateTransitionTransformIntoActionValidationV2
{
    fn transform_into_action_v2<C>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<MasternodeVoteTransitionAction>, Error>;
}

/// The one evonode, one flip rule: a flip carries no weight, and this is what its action
/// records as the vote's strength.
const EMERGENCY_SWITCH_VOTE_STRENGTH: u8 = 1;

impl MasternodeVoteStateTransitionTransformIntoActionValidationV2 for MasternodeVoteTransition {
    /// Version 2 (protocol version 16) also transforms a vote on an emergency switch, and
    /// holds it to the rules of a flip:
    ///
    /// - the switch exists at this protocol version;
    /// - the voter is an evonode (a banned evonode may vote; its flip counts for nothing
    ///   while it is banned);
    /// - the switch has not turned its feature off, which no vote changes;
    /// - the vote changes the evonode's flip: it flips a switch the evonode does not have
    ///   flipped, or withdraws a flip it has;
    /// - the evonode has not changed its flip of the switch
    ///   `max_emergency_switch_flip_changes_per_evonode` times already;
    /// - a flip is not withdrawn while the feature is paused, so the share cannot be lowered
    ///   while the rest of the evonodes are escalating.
    ///
    /// A vote of either other kind transforms through version 1, unchanged.
    fn transform_into_action_v2<C>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<MasternodeVoteTransitionAction>, Error> {
        let Vote::EmergencySwitchVote(emergency_switch_vote) = self.vote() else {
            return self.transform_into_action_v1(platform, validation_mode, tx, platform_version);
        };

        let masternode = match voting_masternode_v0(platform, self.pro_tx_hash()) {
            Ok(masternode) => masternode,
            Err(error) => return Ok(ConsensusValidationResult::new_with_error(error)),
        };

        let mut previous_changes = 0;
        if validation_mode != ValidationMode::NoValidation {
            let result = self.previous_emergency_switch_flip_changes(
                platform,
                &masternode.node_type,
                emergency_switch_vote,
                block_info,
                tx,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }
            previous_changes = result.into_data()?;
        }

        let action = MasternodeVoteTransitionActionV0 {
            pro_tx_hash: self.pro_tx_hash(),
            voter_identity_id: self.voter_identity_id(),
            voting_address: masternode.state.voting_address,
            vote_strength: EMERGENCY_SWITCH_VOTE_STRENGTH,
            vote: ResolvedVote::EmergencySwitchVote(ResolvedEmergencySwitchVote {
                switch: emergency_switch_vote.switch(),
                flipped: emergency_switch_vote.flipped(),
                previous_changes,
            }),
            previous_resource_vote_choice_to_remove: None,
            nonce: self.nonce(),
        }
        .into();

        Ok(ConsensusValidationResult::new_with_data(action))
    }
}

trait EmergencySwitchVoteValidation {
    /// Holds a vote on an emergency switch to the rules of a flip. A valid result carries how
    /// many times the evonode had changed its flip of the switch before; an invalid one the
    /// consensus error that refuses the vote.
    fn previous_emergency_switch_flip_changes<C>(
        &self,
        platform: &PlatformRef<C>,
        voter_node_type: &MasternodeType,
        vote: &EmergencySwitchVote,
        block_info: &BlockInfo,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<u16>, Error>;
}

impl EmergencySwitchVoteValidation for MasternodeVoteTransition {
    fn previous_emergency_switch_flip_changes<C>(
        &self,
        platform: &PlatformRef<C>,
        voter_node_type: &MasternodeType,
        vote: &EmergencySwitchVote,
        block_info: &BlockInfo,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<u16>, Error> {
        let switch = vote.switch();
        let pro_tx_hash = self.pro_tx_hash();

        let refuse =
            |error: ConsensusError| Ok(ConsensusValidationResult::<u16>::new_with_error(error));

        if !switch.exists(platform_version)? {
            return refuse(EmergencySwitchDoesNotExistError::new(switch).into());
        }
        if !matches!(voter_node_type, MasternodeType::Evo) {
            return refuse(EmergencySwitchVoterNotEvonodeError::new(pro_tx_hash).into());
        }
        let status = platform.state.emergency_switch_status(switch);
        if status.is_off() {
            return refuse(EmergencySwitchAlreadyOffError::new(switch).into());
        }

        let existing_flip = platform.drive.fetch_emergency_switch_flip(
            switch,
            pro_tx_hash.to_buffer(),
            tx,
            &mut vec![],
            platform_version,
        )?;
        // An evonode that never voted on the switch does not have it flipped.
        let currently_flipped = existing_flip.is_some_and(|flip| flip.flipped());
        if currently_flipped == vote.flipped() {
            return refuse(
                EmergencySwitchFlipUnchangedError::new(pro_tx_hash, switch, vote.flipped()).into(),
            );
        }
        let previous_changes = existing_flip.map_or(0, |flip| flip.changes());
        let limit = platform_version
            .system_limits
            .max_emergency_switch_flip_changes_per_evonode;
        if previous_changes >= limit {
            return refuse(
                EmergencySwitchFlipChangeLimitReachedError::new(pro_tx_hash, switch, limit).into(),
            );
        }
        if !vote.flipped() {
            if let Some(paused_until_ms) = status.paused_until_ms() {
                if status.is_paused_at(block_info.time_ms) {
                    return refuse(
                        EmergencySwitchFlipWithdrawalWhilePausedError::new(switch, paused_until_ms)
                            .into(),
                    );
                }
            }
        }
        Ok(ConsensusValidationResult::new_with_data(previous_changes))
    }
}
