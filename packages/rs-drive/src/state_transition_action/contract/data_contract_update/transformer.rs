use crate::state_transition_action::contract::data_contract_update::v0::DataContractUpdateTransitionActionV0;
use crate::state_transition_action::contract::data_contract_update::DataContractUpdateTransitionAction;
use crate::state_transition_action::contract::CarriedContractBuild;
use dpp::block::block_info::BlockInfo;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::validation::operations::ProtocolValidationOperation;
use dpp::ProtocolError;
use platform_version::version::PlatformVersion;

impl DataContractUpdateTransitionAction {
    /// tries to transform the DataContractUpdateTransition into a DataContractUpdateTransitionAction
    /// if validation is true the data contract transformation verifies that the data contract is valid
    /// if validation is false, the data contract base structure is created regardless of if it is valid
    pub fn try_from_transition(
        value: DataContractUpdateTransition,
        block_info: &BlockInfo,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match value {
            DataContractUpdateTransition::V0(v0) => {
                Ok(DataContractUpdateTransitionActionV0::try_from_transition(
                    v0,
                    block_info,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?
                .into())
            }
        }
    }

    /// tries to transform the borrowed DataContractUpdateTransition into a DataContractUpdateTransitionAction
    /// if validation is true the data contract transformation verifies that the data contract is valid
    /// if validation is false, the data contract base structure is created regardless of if it is valid
    pub fn try_from_borrowed_transition(
        value: &DataContractUpdateTransition,
        block_info: &BlockInfo,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::try_from_borrowed_transition_built(
            value,
            block_info,
            CarriedContractBuild::Whole { full_validation },
            validation_operations,
            platform_version,
        )
    }

    /// [`Self::try_from_borrowed_transition`] without validation, as a mempool builds the
    /// contract before a block has validated it: the build stops once the contract's document
    /// types compile past the cap a block holds it to, and the contract is refused with the
    /// error a block refuses it with (`DataContract::try_from_carried_format_for_mempool`).
    pub fn try_from_borrowed_transition_for_mempool(
        value: &DataContractUpdateTransition,
        block_info: &BlockInfo,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::try_from_borrowed_transition_built(
            value,
            block_info,
            CarriedContractBuild::ForMempool,
            validation_operations,
            platform_version,
        )
    }

    fn try_from_borrowed_transition_built(
        value: &DataContractUpdateTransition,
        block_info: &BlockInfo,
        build: CarriedContractBuild,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match value {
            DataContractUpdateTransition::V0(v0) => Ok(
                DataContractUpdateTransitionActionV0::try_from_borrowed_transition(
                    v0,
                    block_info,
                    build,
                    validation_operations,
                    platform_version,
                )?
                .into(),
            ),
        }
    }
}
