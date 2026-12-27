use crate::drive::votes::emergency_switch::paths::{
    emergency_switch_flips_path_query, pro_tx_hash_from_emergency_switch_flip_key,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{
    EmergencySwitch, EmergencySwitchFlip, EvonodeEmergencySwitchFlip,
};
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;

impl Drive {
    pub(super) fn fetch_emergency_switch_flips_v0(
        &self,
        switch: EmergencySwitch,
        start_at: Option<([u8; 32], bool)>,
        limit: Option<u16>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<EvonodeEmergencySwitchFlip>, Error> {
        let path_query = emergency_switch_flips_path_query(switch, start_at, limit);
        self.grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?
        .0
        .to_key_elements()
        .into_iter()
        .map(|(key, element)| {
            let pro_tx_hash = pro_tx_hash_from_emergency_switch_flip_key(switch, &key).ok_or(
                Error::Drive(DriveError::CorruptedDriveState(
                    "an emergency switch flip is stored under a key that is not a flip key"
                        .to_string(),
                )),
            )?;
            let flip =
                EmergencySwitchFlip::deserialize_from_bytes_trusted(&element.into_item_bytes()?)?;
            Ok((pro_tx_hash, flip))
        })
        .collect()
    }
}
