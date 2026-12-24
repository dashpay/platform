use crate::drive::votes::emergency_switch::paths::{
    emergency_switch_flip_key, vote_emergency_switch_flips_tree_path,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::grove_operations::DirectQueryType;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchFlip};
use grovedb::TransactionArg;

impl Drive {
    pub(super) fn fetch_emergency_switch_flip_v0(
        &self,
        switch: EmergencySwitch,
        pro_tx_hash: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<EmergencySwitchFlip>, Error> {
        self.grove_get_raw_optional_item(
            (&vote_emergency_switch_flips_tree_path()).into(),
            &emergency_switch_flip_key(switch, &pro_tx_hash),
            DirectQueryType::StatefulDirectQuery,
            transaction,
            drive_operations,
            &platform_version.drive,
        )?
        .map(|bytes| Ok(EmergencySwitchFlip::deserialize_from_bytes_trusted(&bytes)?))
        .transpose()
    }
}
