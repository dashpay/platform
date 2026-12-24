use crate::drive::votes::emergency_switch::paths::{
    emergency_switch_flip_key, vote_emergency_switch_flips_tree_path_vec,
};
use crate::drive::votes::resolved::votes::resolved_emergency_switch_vote::ResolvedEmergencySwitchVote;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::object_size_info::PathKeyElementInfo::PathKeyElement;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::serialization::PlatformSerializable;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitchFlip;
use grovedb::{Element, TransactionArg};

impl Drive {
    pub(super) fn register_emergency_switch_flip_v0(
        &self,
        voter_pro_tx_hash: [u8; 32],
        vote: ResolvedEmergencySwitchVote,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let batch_operations = self.register_emergency_switch_flip_operations_v0(
            voter_pro_tx_hash,
            vote,
            platform_version,
        )?;
        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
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

    pub(super) fn register_emergency_switch_flip_operations_v0(
        &self,
        voter_pro_tx_hash: [u8; 32],
        vote: ResolvedEmergencySwitchVote,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations: Vec<LowLevelDriveOperation> = vec![];
        let changes = vote.previous_changes.checked_add(1).ok_or(Error::Drive(
            DriveError::CorruptedDriveState(
                "an evonode changed its flip of an emergency switch too many times to count"
                    .to_string(),
            ),
        ))?;
        let flip = EmergencySwitchFlip::new(vote.flipped, changes);
        // The flip the evonode had, if any, is under the same key: this replaces it.
        self.batch_insert::<0>(
            PathKeyElement((
                vote_emergency_switch_flips_tree_path_vec(),
                emergency_switch_flip_key(vote.switch, &voter_pro_tx_hash).to_vec(),
                Element::new_item(flip.serialize_to_bytes()?),
            )),
            &mut drive_operations,
            &platform_version.drive,
        )?;
        Ok(drive_operations)
    }
}
