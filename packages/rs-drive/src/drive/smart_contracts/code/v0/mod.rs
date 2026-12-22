use crate::drive::smart_contracts::paths::{ContractPart, SmartContractTree};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::module_hash;
use dpp::smart_contract::version::ContractVersion;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    pub(super) fn fetch_executable_version_v0(
        &self,
        contract_id: Identifier,
        version: u32,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractVersion>, Error> {
        self.read_smart_contract_record(
            SmartContractTree::contract_part(contract_id, ContractPart::Versions),
            &version.to_be_bytes(),
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    pub(super) fn fetch_contract_module_v0(
        &self,
        contract_id: Identifier,
        code_hash: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Vec<u8>>, Error> {
        self.read_smart_contract_item(
            SmartContractTree::contract_part(contract_id, ContractPart::Modules),
            &code_hash,
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    pub(super) fn add_contract_module_operations_v0(
        &self,
        contract_id: Identifier,
        module: Vec<u8>,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        Ok(vec![Self::write_smart_contract_element_operation(
            SmartContractTree::contract_part(contract_id, ContractPart::Modules),
            module_hash(&module).to_vec(),
            Element::new_item(module),
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )?])
    }

    pub(super) fn set_contract_version_operations_v0(
        &self,
        contract_id: Identifier,
        number: u32,
        version: &ContractVersion,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        Ok(vec![Self::write_smart_contract_element_operation(
            SmartContractTree::contract_part(contract_id, ContractPart::Versions),
            number.to_be_bytes().to_vec(),
            Element::new_item(version.serialize_to_bytes()?),
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )?])
    }
}
