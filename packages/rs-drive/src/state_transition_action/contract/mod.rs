/// contract fee claim
pub mod contract_fee_claim;
/// user moderation
pub mod contract_user_moderation;
/// create
pub mod data_contract_create;
/// update
pub mod data_contract_update;
/// the settle of an elected contract's moderators pot
pub mod moderators_pot_settlement;
/// smart contract
pub mod smart_contract;

use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::validation::operations::ProtocolValidationOperation;
use dpp::ProtocolError;
use platform_version::version::PlatformVersion;

/// How the contract a create or update transition carries is built into its action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CarriedContractBuild {
    /// Built whole, under the rules of registration where `full_validation` is set
    /// ([`DataContract::try_from_platform_versioned`]): as a block builds it.
    Whole {
        /// Whether the rules of registration are applied.
        full_validation: bool,
    },
    /// Built as a mempool builds it before a block has validated it: without the rules of
    /// registration, and stopped once its document types compile past the cap a block holds
    /// the contract to ([`DataContract::try_from_carried_format_for_mempool`]).
    ForMempool,
}

impl CarriedContractBuild {
    /// The contract `carried` builds to.
    pub(crate) fn build(
        self,
        carried: DataContractInSerializationFormat,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<DataContract, ProtocolError> {
        match self {
            CarriedContractBuild::Whole { full_validation } => {
                DataContract::try_from_platform_versioned(
                    carried,
                    full_validation,
                    validation_operations,
                    platform_version,
                )
            }
            CarriedContractBuild::ForMempool => DataContract::try_from_carried_format_for_mempool(
                carried,
                validation_operations,
                platform_version,
            ),
        }
    }
}
