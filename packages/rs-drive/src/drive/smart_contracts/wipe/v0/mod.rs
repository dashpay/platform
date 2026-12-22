mod clean;

use crate::drive::smart_contracts::paths::SmartContractTree;
use crate::drive::smart_contracts::records::corrupted_key;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::{Element, QueryItem, TransactionArg};
use std::ops::RangeFull;

impl Drive {
    pub(super) fn take_credits_of_wiped_contract_v0(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        let drive_version = &platform_version.drive;
        let held = self
            .read_smart_contract_sum(
                SmartContractTree::AllCredits,
                contract_id.as_slice(),
                transaction,
                &mut vec![],
                drive_version,
            )?
            .unwrap_or_default();
        let credits = Credits::try_from(held).map_err(|_| miscounted_credits(contract_id))?;
        // The buckets still count towards the sum of the root tree until each is deleted.
        let writes = [
            (
                SmartContractTree::WipedCredits,
                contract_id.to_vec(),
                Element::new_sum_item(-held),
            ),
            (
                SmartContractTree::Wipes,
                contract_id.to_vec(),
                Element::new_item(vec![]),
            ),
        ];
        let drive_operations =
            Self::write_smart_contract_elements_operations(writes, &mut None, drive_version)?;
        self.apply_batch_low_level_drive_operations(
            None,
            transaction,
            drive_operations,
            &mut vec![],
            drive_version,
        )?;
        Ok(credits)
    }

    pub(super) fn fetch_contracts_to_clean_v0(
        &self,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        self.read_smart_contract_range(
            SmartContractTree::Wipes,
            QueryItem::RangeFull(RangeFull),
            limit,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        .into_iter()
        .map(|(key, _)| {
            Identifier::from_bytes(&key).map_err(|_| corrupted_key(SmartContractTree::Wipes, &key))
        })
        .collect()
    }

    pub(super) fn stop_cleaning_wiped_contract_v0(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let drive_version = &platform_version.drive;
        let mut drive_operations = vec![];
        self.delete_smart_contract_element_operations(
            SmartContractTree::Wipes,
            contract_id.as_slice(),
            0,
            &mut None,
            transaction,
            &mut drive_operations,
            drive_version,
        )?;
        self.apply_batch_low_level_drive_operations(
            None,
            transaction,
            drive_operations,
            &mut vec![],
            drive_version,
        )
    }
}

fn miscounted_credits(contract_id: Identifier) -> Error {
    Error::Drive(DriveError::CorruptedDriveState(format!(
        "the credits of contract {contract_id} are miscounted"
    )))
}
