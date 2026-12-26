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
    /// Version 3 (protocol version 17) also registers a vote in a poll about a contract, and
    /// any other vote through version 2, unchanged. A vote about a contract is free, and carries
    /// no strength: one evonode, one vote.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn register_identity_vote_v3(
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
            ResolvedVote::ContractVote(contract_vote) => {
                let batch_operations = self.register_contract_poll_vote_operations(
                    voter_pro_tx_hash.into(),
                    &contract_vote,
                    transaction,
                    platform_version,
                )?;
                let mut drive_operations = vec![];
                self.apply_batch_low_level_drive_operations(
                    None,
                    transaction,
                    batch_operations,
                    &mut drive_operations,
                    &platform_version.drive,
                )?;
                self.calculate_fee(
                    None,
                    Some(drive_operations),
                    &block_info.epoch,
                    platform_version,
                )
            }
            other_vote => self.register_identity_vote_v2(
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

    pub(super) fn register_identity_vote_operations_v3(
        &self,
        voter_pro_tx_hash: [u8; 32],
        strength: u8,
        vote: ResolvedVote,
        previous_resource_vote_choice_to_remove: Option<(ResourceVoteChoice, PreviousVoteCount)>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match vote {
            ResolvedVote::ContractVote(contract_vote) => self
                .register_contract_poll_vote_operations(
                    voter_pro_tx_hash.into(),
                    &contract_vote,
                    transaction,
                    platform_version,
                ),
            other_vote => self.register_identity_vote_operations_v2(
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
