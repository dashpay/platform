use crate::error::Error;
use dpp::dashcore::Network;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

use super::v3::DataContractCreateStateTransitionBasicStructureValidationV3;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_create) trait DataContractCreateStateTransitionBasicStructureValidationV4
{
    fn validate_basic_structure_v4(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DataContractCreateStateTransitionBasicStructureValidationV4 for DataContractCreateTransition {
    /// Generation 3, then the contract's fee shares declaration (`config.feeShares`) must keep
    /// its pure-data rules (`ContractFeeShares::validate`): a total within the limit, at least
    /// one and at most the limit of allocations, each to a different identity and of at least
    /// one share, adding up to the total exactly, and well formed release rules. A broken rule
    /// is refused without a fee, like every other refusal here. A contract declaring no fee
    /// shares is judged as by generation 3.
    ///
    /// That the identities named exist is checked against the state. No protocol version
    /// admits a contract that declares fee shares yet: decoding refuses it as not active
    /// before this runs.
    fn validate_basic_structure_v4(
        &self,
        network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let v3_result = self.validate_basic_structure_v3(network_type, platform_version)?;
        if !v3_result.is_valid() {
            return Ok(v3_result);
        }

        Ok(self
            .data_contract()
            .validate_fee_shares_declaration(platform_version)?)
    }
}
