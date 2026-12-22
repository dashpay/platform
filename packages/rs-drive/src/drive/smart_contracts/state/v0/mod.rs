use crate::drive::smart_contracts::paths::{
    due_key, ContractPart, SmartContractTree, CONTRACT_EXECUTABLE_KEY,
    CONTRACT_EXECUTION_STATE_KEY, CONTRACT_JOBS_KEY, CONTRACT_MODULES_KEY, CONTRACT_RECEIPTS_KEY,
    CONTRACT_VERSIONS_KEY,
};
use crate::drive::smart_contracts::records::corrupted_key;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::serialization::PlatformSerializable;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::version::PlatformVersion;
use grovedb::{Element, QueryItem, TransactionArg};

impl Drive {
    pub(super) fn fetch_contract_execution_state_v0(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractExecutionState>, Error> {
        self.read_smart_contract_record(
            SmartContractTree::contract(contract_id),
            &[CONTRACT_EXECUTION_STATE_KEY],
            transaction,
            drive_operations,
            &platform_version.drive,
        )
    }

    pub(super) fn add_contract_executable_operations_v0(
        &self,
        contract_id: Identifier,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let executable = SmartContractTree::contract_part(contract_id, ContractPart::Executable);
        let mut trees = vec![(
            SmartContractTree::contract(contract_id),
            vec![CONTRACT_EXECUTABLE_KEY],
            Element::empty_tree(),
        )];
        for key in [
            CONTRACT_MODULES_KEY,
            CONTRACT_JOBS_KEY,
            CONTRACT_RECEIPTS_KEY,
            CONTRACT_VERSIONS_KEY,
        ] {
            trees.push((executable, vec![key], Element::empty_tree()));
        }
        trees.push((
            SmartContractTree::AllCredits,
            contract_id.to_vec(),
            Element::empty_sum_tree(),
        ));
        Self::write_smart_contract_elements_operations(
            trees,
            estimated_costs_only_with_layer_info,
            &platform_version.drive,
        )
    }

    pub(super) fn set_contract_execution_state_operations_v0(
        &self,
        contract_id: Identifier,
        previous: Option<&ContractExecutionState>,
        state: &ContractExecutionState,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let drive_version = &platform_version.drive;
        let mut drive_operations = vec![Self::write_smart_contract_element_operation(
            SmartContractTree::contract(contract_id),
            vec![CONTRACT_EXECUTION_STATE_KEY],
            Element::new_item(state.serialize_to_bytes()?),
            estimated_costs_only_with_layer_info,
            drive_version,
        )?];
        let activates_at = |state: &ContractExecutionState| {
            state
                .v0()
                .pending
                .as_ref()
                .and_then(|pending| pending.activates_at_ms)
        };
        let was_due_at = previous.and_then(activates_at);
        let is_due_at = activates_at(state);
        if was_due_at == is_due_at {
            return Ok(drive_operations);
        }
        if let Some(time_ms) = was_due_at {
            self.delete_smart_contract_element_operations(
                SmartContractTree::DueActivations,
                &due_key(time_ms, &[contract_id]),
                0,
                estimated_costs_only_with_layer_info,
                transaction,
                &mut drive_operations,
                drive_version,
            )?;
        }
        if let Some(time_ms) = is_due_at {
            drive_operations.push(Self::write_smart_contract_element_operation(
                SmartContractTree::DueActivations,
                due_key(time_ms, &[contract_id]),
                Element::new_item(vec![]),
                estimated_costs_only_with_layer_info,
                drive_version,
            )?);
        }
        Ok(drive_operations)
    }

    pub(super) fn fetch_contracts_with_code_v0(
        &self,
        after: Option<Identifier>,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        // Each has a tree for its credits, empty or not.
        let tree = SmartContractTree::AllCredits;
        let range = match after {
            Some(contract_id) => QueryItem::RangeAfter(contract_id.to_vec()..),
            None => QueryItem::RangeFull(..),
        };
        self.read_smart_contract_range(
            tree,
            range,
            limit,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        .into_iter()
        .map(|(key, _)| Identifier::from_bytes(&key).map_err(|_| corrupted_key(tree, &key)))
        .collect()
    }

    pub(super) fn fetch_due_contract_activations_v0(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        let due = self.read_due_in_smart_contract_queue::<1>(
            SmartContractTree::DueActivations,
            time_ms,
            limit,
            transaction,
            &platform_version.drive,
        )?;
        Ok(due
            .into_iter()
            .map(|(_, [contract_id])| contract_id)
            .collect())
    }
}
