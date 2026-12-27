use crate::drive::votes::emergency_switch::paths::emergency_switch_statuses_path_query;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use grovedb::query_result_type::QueryResultType;
use grovedb::TransactionArg;
use std::collections::BTreeMap;

impl Drive {
    pub(super) fn fetch_emergency_switch_statuses_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<EmergencySwitch, EmergencySwitchStatus>, Error> {
        self.grove_get_raw_path_query(
            &emergency_switch_statuses_path_query(),
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?
        .0
        .to_key_elements()
        .into_iter()
        .map(|(key, element)| {
            let switch =
                EmergencySwitch::from_storage_key(&key)
                    .ok_or(Error::Drive(DriveError::CorruptedDriveState(
                    "an emergency switch status is stored for a switch this software does not know"
                        .to_string(),
                )))?;
            let status =
                EmergencySwitchStatus::deserialize_from_bytes_trusted(&element.into_item_bytes()?)?;
            Ok((switch, status))
        })
        .collect()
    }
}
