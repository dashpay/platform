use crate::drive::votes::resolved::votes::ResolvedVote;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::state_transition_action::identity::masternode_vote::v0::PreviousVoteCount;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Version 2 (protocol version 16) registers a vote of any kind: an evonode's flip of an
    /// emergency switch under the emergency switches branch, and a resource vote or a yes/no
    /// vote through version 1, unchanged. A flip carries no strength: one evonode, one flip.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn register_identity_vote_v2(
        &self,
        voter_pro_tx_hash: [u8; 32],
        strength: u8,
        vote: ResolvedVote,
        previous_resource_vote_choice_to_remove: Option<(ResourceVoteChoice, PreviousVoteCount)>,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match vote {
            ResolvedVote::EmergencySwitchVote(emergency_switch_vote) => self
                .register_emergency_switch_flip(
                    voter_pro_tx_hash,
                    emergency_switch_vote,
                    block_info,
                    transaction,
                    platform_version,
                ),
            other_vote => self.register_identity_vote_v1(
                voter_pro_tx_hash,
                strength,
                other_vote,
                previous_resource_vote_choice_to_remove,
                block_info,
                transaction,
                platform_version,
            ),
        }
    }

    pub(super) fn register_identity_vote_operations_v2(
        &self,
        voter_pro_tx_hash: [u8; 32],
        strength: u8,
        vote: ResolvedVote,
        previous_resource_vote_choice_to_remove: Option<(ResourceVoteChoice, PreviousVoteCount)>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match vote {
            ResolvedVote::EmergencySwitchVote(emergency_switch_vote) => self
                .register_emergency_switch_flip_operations(
                    voter_pro_tx_hash,
                    emergency_switch_vote,
                    platform_version,
                ),
            other_vote => self.register_identity_vote_operations_v1(
                voter_pro_tx_hash,
                strength,
                other_vote,
                previous_resource_vote_choice_to_remove,
                transaction,
                platform_version,
            ),
        }
    }
}
