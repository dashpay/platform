mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// The credits a bucket of a contract holds. A bucket nothing was ever put in holds none.
    ///
    /// The buckets of a wiped contract still show what they held, which it no longer has: ask
    /// for its state first.
    pub fn fetch_contract_bucket_credits(
        &self,
        contract_id: Identifier,
        bucket: &str,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        smart_contract_dispatch!(
            platform_version,
            credits,
            "fetch_contract_bucket_credits",
            self.fetch_contract_bucket_credits_v0(
                contract_id,
                bucket,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// Puts credits in a bucket of a contract with code.
    pub(crate) fn add_to_contract_bucket_operations(
        &self,
        contract_id: Identifier,
        bucket: &str,
        amount: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            credits,
            "add_to_contract_bucket_operations",
            self.add_to_contract_bucket_operations_v0(
                contract_id,
                bucket,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )
        )
    }

    /// Takes credits out of a bucket of a contract, which must hold them.
    pub(crate) fn remove_from_contract_bucket_operations(
        &self,
        contract_id: Identifier,
        bucket: &str,
        amount: Credits,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            credits,
            "remove_from_contract_bucket_operations",
            self.remove_from_contract_bucket_operations_v0(
                contract_id,
                bucket,
                amount,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )
        )
    }
}
