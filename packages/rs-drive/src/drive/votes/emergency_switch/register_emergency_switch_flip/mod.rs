mod v0;

use crate::drive::votes::resolved::votes::resolved_emergency_switch_vote::ResolvedEmergencySwitchVote;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Stores an evonode's flip of an emergency switch as its vote leaves it, replacing the
    /// flip it had.
    ///
    /// # Parameters
    /// - `voter_pro_tx_hash`: the evonode.
    /// - `vote`: the resolved vote: the switch, whether it is flipped, and how many times the
    ///   evonode had changed its flip before.
    /// - `block_info`: the block the vote is registered in.
    /// - `transaction`: the transaction to write in.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The fees of the write. A vote on an emergency switch is free: nobody is charged them.
    pub fn register_emergency_switch_flip(
        &self,
        voter_pro_tx_hash: [u8; 32],
        vote: ResolvedEmergencySwitchVote,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .register_emergency_switch_flip
        {
            Some(0) => self.register_emergency_switch_flip_v0(
                voter_pro_tx_hash,
                vote,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "register_emergency_switch_flip".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "register_emergency_switch_flip".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// The operations that store an evonode's flip of an emergency switch.
    ///
    /// # Parameters
    /// - `voter_pro_tx_hash`: the evonode.
    /// - `vote`: the resolved vote.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The operations.
    pub fn register_emergency_switch_flip_operations(
        &self,
        voter_pro_tx_hash: [u8; 32],
        vote: ResolvedEmergencySwitchVote,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .register_emergency_switch_flip
        {
            Some(0) => self.register_emergency_switch_flip_operations_v0(
                voter_pro_tx_hash,
                vote,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "register_emergency_switch_flip_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "register_emergency_switch_flip_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
