use crate::drive::votes::emergency_switch::paths::vote_emergency_switch_statuses_tree_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::serialization::PlatformSerializable;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use grovedb::{Element, TransactionArg};

impl Drive {
    pub(super) fn store_emergency_switch_status_v0(
        &self,
        switch: EmergencySwitch,
        status: &EmergencySwitchStatus,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert(
            (&vote_emergency_switch_statuses_tree_path()).into(),
            &switch.storage_key(),
            Element::new_item(status.serialize_to_bytes()?),
            transaction,
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
