mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::smart_contract::version::ContractVersion;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// One executable version of a contract: its manifest and its lifecycle.
    pub fn fetch_executable_version(
        &self,
        contract_id: Identifier,
        version: u32,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractVersion>, Error> {
        smart_contract_dispatch!(
            platform_version,
            code,
            "fetch_executable_version",
            self.fetch_executable_version_v0(
                contract_id,
                version,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// The bytes of a module stored for a contract, by their SHA-256.
    pub fn fetch_contract_module(
        &self,
        contract_id: Identifier,
        code_hash: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Vec<u8>>, Error> {
        smart_contract_dispatch!(
            platform_version,
            code,
            "fetch_contract_module",
            self.fetch_contract_module_v0(
                contract_id,
                code_hash,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// Stores a module for a contract, under its SHA-256. Nothing ever deletes it.
    pub(crate) fn add_contract_module_operations(
        &self,
        contract_id: Identifier,
        module: Vec<u8>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            code,
            "add_contract_module_operations",
            self.add_contract_module_operations_v0(
                contract_id,
                module,
                estimated_costs_only_with_layer_info,
                platform_version,
            )
        )
    }

    /// Stores a version of a contract, or replaces its lifecycle. Its manifest never changes.
    pub(crate) fn set_contract_version_operations(
        &self,
        contract_id: Identifier,
        number: u32,
        version: &ContractVersion,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            code,
            "set_contract_version_operations",
            self.set_contract_version_operations_v0(
                contract_id,
                number,
                version,
                estimated_costs_only_with_layer_info,
                platform_version,
            )
        )
    }
}
