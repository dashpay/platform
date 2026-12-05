use crate::drive::votes::emergency_switch::paths::{
    emergency_switch_flip_key, vote_emergency_switch_flips_tree_path,
    vote_emergency_switches_tree_path, EMERGENCY_SWITCH_FLIPS_TREE_KEY,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::{BatchDeleteApplyType, DirectQueryType};
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use grovedb::{MaybeTree, TransactionArg};

impl Drive {
    pub(super) fn remove_emergency_switch_flips_given_by_identities_v0(
        &self,
        pro_tx_hashes: &[Vec<u8>],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // A chain whose first block of this protocol version has not created the branch yet
        // holds no flip.
        let has_flips_tree = self.grove_has_raw(
            (&vote_emergency_switches_tree_path()).into(),
            &[EMERGENCY_SWITCH_FLIPS_TREE_KEY],
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?;
        if !has_flips_tree {
            return Ok(());
        }
        let flips_path = vote_emergency_switch_flips_tree_path();
        let mut deletion_batch: Vec<LowLevelDriveOperation> = vec![];
        for pro_tx_hash in pro_tx_hashes {
            let pro_tx_hash: [u8; 32] = pro_tx_hash.as_slice().try_into().map_err(|_| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "a masternode's pro tx hash must be 32 bytes",
                ))
            })?;
            for switch in EmergencySwitch::existing(platform_version)? {
                let key = emergency_switch_flip_key(*switch, &pro_tx_hash);
                let has_flip = self.grove_has_raw(
                    (&flips_path).into(),
                    &key,
                    DirectQueryType::StatefulDirectQuery,
                    transaction,
                    &mut vec![],
                    &platform_version.drive,
                )?;
                if !has_flip {
                    continue;
                }
                self.batch_delete(
                    (&flips_path).into(),
                    &key,
                    BatchDeleteApplyType::StatefulBatchDelete {
                        is_known_to_be_subtree_with_sum: Some(MaybeTree::NotTree),
                    },
                    transaction,
                    &mut deletion_batch,
                    &platform_version.drive,
                )?;
            }
        }
        if deletion_batch.is_empty() {
            return Ok(());
        }
        self.apply_batch_low_level_drive_operations(
            None,
            transaction,
            deletion_batch,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
