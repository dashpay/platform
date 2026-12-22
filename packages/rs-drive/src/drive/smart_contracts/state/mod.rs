mod v0;

use crate::drive::smart_contracts::smart_contract_dispatch;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identifier::Identifier;
use dpp::prelude::TimestampMillis;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Whether a contract has code and what its code may do now: `None` for a contract without
    /// code, and for one that does not exist.
    ///
    /// # Parameters
    /// - `drive_operations`: receives what the read costs.
    pub fn fetch_contract_execution_state(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ContractExecutionState>, Error> {
        smart_contract_dispatch!(
            platform_version,
            state,
            "fetch_contract_execution_state",
            self.fetch_contract_execution_state_v0(
                contract_id,
                transaction,
                drive_operations,
                platform_version,
            )
        )
    }

    /// Whether the evonodes wiped a contract, whose documents and tokens blocks may still be
    /// deleting. Reads nothing before contracts can have code. Nobody is billed for the read.
    pub fn is_contract_wiped(
        &self,
        contract_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        if platform_version
            .drive
            .methods
            .smart_contract
            .state
            .is_none()
        {
            return Ok(false);
        }
        let state = self.fetch_contract_execution_state(
            contract_id,
            transaction,
            &mut vec![],
            platform_version,
        )?;
        Ok(state.is_some_and(|state| state.v0().wiped))
    }

    /// The contracts that have code, in the order of their ids: the first `limit` of those after
    /// `after`.
    pub fn fetch_contracts_with_code(
        &self,
        after: Option<Identifier>,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        smart_contract_dispatch!(
            platform_version,
            state,
            "fetch_contracts_with_code",
            self.fetch_contracts_with_code_v0(after, limit, transaction, platform_version)
        )
    }

    /// Creates the trees a contract with code needs. Its state is written on its own
    /// ([`Self::set_contract_execution_state_operations`]).
    pub(crate) fn add_contract_executable_operations(
        &self,
        contract_id: Identifier,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            state,
            "add_contract_executable_operations",
            self.add_contract_executable_operations_v0(
                contract_id,
                estimated_costs_only_with_layer_info,
                platform_version,
            )
        )
    }

    /// Replaces the state of a contract with code, and queues the version that waits in it for
    /// the time it activates.
    ///
    /// # Parameters
    /// - `previous`: the state it replaces. `None` for a contract that had no code.
    pub(crate) fn set_contract_execution_state_operations(
        &self,
        contract_id: Identifier,
        previous: Option<&ContractExecutionState>,
        state: &ContractExecutionState,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        smart_contract_dispatch!(
            platform_version,
            state,
            "set_contract_execution_state_operations",
            self.set_contract_execution_state_operations_v0(
                contract_id,
                previous,
                state,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )
        )
    }

    /// The contracts whose waiting version activates at `time_ms` or before, the longest due
    /// first.
    pub fn fetch_due_contract_activations(
        &self,
        time_ms: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Identifier>, Error> {
        smart_contract_dispatch!(
            platform_version,
            state,
            "fetch_due_contract_activations",
            self.fetch_due_contract_activations_v0(time_ms, limit, transaction, platform_version)
        )
    }
}
