use crate::drive::smart_contracts::paths::SmartContractTree;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::identity::IdentityError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::balances::credits::MAX_CREDITS;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    pub(super) fn fetch_contract_bucket_credits_v0(
        &self,
        contract_id: Identifier,
        bucket: &str,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        let credits = self
            .read_smart_contract_sum(
                SmartContractTree::Credits { contract_id },
                bucket.as_bytes(),
                transaction,
                drive_operations,
                &platform_version.drive,
            )?
            .unwrap_or_default();
        Credits::try_from(credits).map_err(|_| {
            Error::Drive(DriveError::CorruptedDriveState(format!(
                "bucket {bucket} of contract {contract_id} holds {credits} credits"
            )))
        })
    }

    pub(super) fn add_to_contract_bucket_operations_v0(
        &self,
        contract_id: Identifier,
        bucket: &str,
        amount: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = vec![];
        let credits = self
            .fetch_contract_bucket_credits_v0(
                contract_id,
                bucket,
                transaction,
                &mut drive_operations,
                platform_version,
            )?
            .checked_add(amount)
            .filter(|credits| *credits < MAX_CREDITS)
            .ok_or(Error::Identity(IdentityError::CriticalBalanceOverflow(
                "a bucket of a contract would hold more credits than there can be",
            )))?;
        drive_operations.push(Self::set_contract_bucket_operation(
            contract_id,
            bucket,
            credits,
            estimated_costs_only_with_layer_info,
            platform_version,
        )?);
        Ok(drive_operations)
    }

    pub(super) fn remove_from_contract_bucket_operations_v0(
        &self,
        contract_id: Identifier,
        bucket: &str,
        amount: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = vec![];
        let credits = self
            .fetch_contract_bucket_credits_v0(
                contract_id,
                bucket,
                transaction,
                &mut drive_operations,
                platform_version,
            )?
            .checked_sub(amount)
            .ok_or_else(|| {
                Error::Drive(DriveError::CorruptedDriveState(format!(
                    "{amount} credits taken from bucket {bucket} of contract {contract_id}, \
                     which holds less"
                )))
            })?;
        drive_operations.push(Self::set_contract_bucket_operation(
            contract_id,
            bucket,
            credits,
            estimated_costs_only_with_layer_info,
            platform_version,
        )?);
        Ok(drive_operations)
    }

    fn set_contract_bucket_operation(
        contract_id: Identifier,
        bucket: &str,
        credits: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<LowLevelDriveOperation, Error> {
        let sum = i64::try_from(credits).map_err(|_| {
            Error::Identity(IdentityError::CriticalBalanceOverflow(
                "a bucket of a contract would hold more credits than there can be",
            ))
        })?;
        Self::write_smart_contract_element_operation(
            SmartContractTree::Credits { contract_id },
            bucket.as_bytes().to_vec(),
            Element::new_sum_item(sum),
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )
    }
}
