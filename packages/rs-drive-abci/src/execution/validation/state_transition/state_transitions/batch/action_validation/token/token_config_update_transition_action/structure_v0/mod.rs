use dpp::consensus::state::data_contract::data_contract_is_readonly_error::DataContractIsReadonlyError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::config::v0::DataContractConfigGettersV0;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::TokenBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::token_transition::token_config_update_transition_action::{
    TokenConfigUpdateTransitionAction, TokenConfigUpdateTransitionActionAccessorsV0,
};

use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch) trait TokenConfigUpdateTransitionActionStructureValidationV0
{
    fn validate_structure_v0(
        &self,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl TokenConfigUpdateTransitionActionStructureValidationV0 for TokenConfigUpdateTransitionAction {
    /// First, the contract may not be read-only (`DataContractIsReadonlyError`, 40001): a token's
    /// configuration is part of its contract, so performing the update stores the contract again,
    /// which Drive refuses for a read-only one. An update that is not performed yet, a group
    /// member's vote, is refused too, as the group action it opens or joins could never close.
    ///
    /// Then the marketplace rules of the trade mode the update proposes (reached with a tradeable
    /// mode from protocol version 16, the first whose `is_allowed` gate lets one through): a
    /// `MarketplaceTradeMode` item can make a token tradeable only if the token is transferable
    /// (`NonTransferableTokenTradeableError`, 10281), the rule contract create and update apply to
    /// the configuration they carry. `transferable` is fixed at creation and no other item changes
    /// the trade mode, so the proposed mode is checked against the configuration the action
    /// carries, without building the proposed configuration and without a read.
    ///
    /// Then, for an update that is performed, the contract it stores held to the compiled size
    /// cap (`DataContractCompiledMaxSizeExceededError`, 10282), as contract create and update
    /// are: the update re-stores the whole contract compiled, a contract stored before
    /// protocol version 15 for the first time. The compile is charged to `execution_context`.
    fn validate_structure_v0(
        &self,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let contract = &self.base().data_contract_fetch_info_ref().contract;
        if contract.config().readonly() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DataContractIsReadonlyError::new(contract.id()).into(),
            ));
        }
        if let TokenConfigurationChangeItem::MarketplaceTradeMode(trade_mode) =
            self.update_token_configuration_item()
        {
            let result = self.base().token_configuration()?.validate_trade_mode(
                trade_mode,
                self.token_position(),
                platform_version,
            );
            if !result.is_valid() {
                return Ok(result);
            }
        }
        if !self.base().perform_action() {
            return Ok(SimpleConsensusValidationResult::new());
        }
        let mut validation_operations = vec![];
        let result = self
            .updated_contract()?
            .validate_compiled_size(&mut validation_operations, platform_version)?;
        execution_context.add_dpp_operations(validation_operations);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::pad_contract;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::accessors::v1::DataContractV1Setters;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
    use dpp::data_contract::config::v0::DataContractConfigSettersV0;
    use dpp::identifier::Identifier;
    use drive::drive::contract::DataContractFetchInfo;
    use drive::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::{
        TokenBaseTransitionAction, TokenBaseTransitionActionV0,
    };
    use drive::state_transition_action::batch::batched_transition::token_transition::token_config_update_transition_action::TokenConfigUpdateTransitionActionV0;
    use platform_version::DefaultForPlatformVersion;
    use std::sync::Arc;

    /// A max supply update of a token added to the DPNS contract, performed or not.
    fn max_supply_update(perform_action: bool) -> TokenConfigUpdateTransitionAction {
        max_supply_update_on_contract(perform_action, false)
    }

    /// A max supply update of a token added to the DPNS contract, performed or not, with the
    /// contract read-only or not.
    fn max_supply_update_on_contract(
        perform_action: bool,
        readonly: bool,
    ) -> TokenConfigUpdateTransitionAction {
        let mut fetch_info = DataContractFetchInfo::dpns_contract_fixture(
            PlatformVersion::latest().protocol_version,
        );
        fetch_info.contract.config_mut().set_readonly(readonly);
        fetch_info.contract.add_token(
            0,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        );
        TokenConfigUpdateTransitionAction::V0(TokenConfigUpdateTransitionActionV0 {
            base: TokenBaseTransitionAction::V0(TokenBaseTransitionActionV0 {
                token_id: Identifier::from([1; 32]),
                identity_contract_nonce: 1,
                token_contract_position: 0,
                data_contract: Arc::new(fetch_info),
                store_in_group: None,
                perform_action,
            }),
            update_token_configuration_item: TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
            public_note: None,
        })
    }

    fn execution_context(platform_version: &PlatformVersion) -> StateTransitionExecutionContext {
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("expected an execution context")
    }

    /// The latest protocol version with a compiled size cap every contract is over.
    fn latest_with_a_tiny_compiled_size_cap() -> PlatformVersion {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version.system_limits.max_compiled_contract_size = Some(100);
        platform_version
    }

    #[test]
    fn should_admit_a_performed_update_whose_contract_compiles_under_the_cap() {
        let result = max_supply_update(true)
            .validate_structure_v0(
                &mut execution_context(PlatformVersion::latest()),
                PlatformVersion::latest(),
            )
            .expect("expected the check to run");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_refuse_a_performed_update_whose_contract_compiles_over_the_cap() {
        let result = max_supply_update(true)
            .validate_structure_v0(
                &mut execution_context(PlatformVersion::latest()),
                &latest_with_a_tiny_compiled_size_cap(),
            )
            .expect("expected the check to run");
        assert!(matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::DataContractCompiledMaxSizeExceededError(error)
            )] if error.max_compiled_size() == 100
        ));
    }

    #[test]
    fn should_refuse_an_update_on_a_readonly_contract_performed_or_not() {
        for perform_action in [true, false] {
            let action = max_supply_update_on_contract(perform_action, true);
            let contract_id = action.base().data_contract_id();
            let result = action
                .validate_structure_v0(
                    &mut execution_context(PlatformVersion::latest()),
                    PlatformVersion::latest(),
                )
                .expect("expected the check to run");
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::StateError(StateError::DataContractIsReadonlyError(error))]
                        if *error.data_contract_id() == contract_id
                ),
                "perform_action={perform_action}: {:?}",
                result.errors
            );
        }
    }

    #[test]
    fn should_measure_the_stored_contract_only_on_the_vote_performing_a_token_update() {
        let version = PlatformVersion::latest();
        for perform in [false, true] {
            let mut action = max_supply_update(perform);
            let TokenConfigUpdateTransitionAction::V0(update) = &mut action;
            let TokenBaseTransitionAction::V0(base) = &mut update.base;
            let contract = &mut Arc::make_mut(&mut base.data_contract).contract;
            let mut format =
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    contract, version,
                )
                .unwrap();
            // Adding a five-byte max supply to a contract just inside the limit puts it one byte over.
            pad_contract(&mut format, 99_996, version);
            *contract =
                DataContract::try_from_platform_versioned(format, true, &mut vec![], version)
                    .unwrap();
            update.update_token_configuration_item =
                TokenConfigurationChangeItem::MaxSupply(Some(1_000_000));
            let result = action
                .validate_structure_v0(&mut execution_context(version), version)
                .unwrap();
            if perform {
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(BasicError::DataContractMaxSerializedSizeExceededError(e))]
                            if e.serialized_size() == 100_001 && e.max_serialized_size() == 100_000
                    ),
                    "{:?}",
                    result.errors
                );
            } else {
                assert!(result.is_valid(), "{:?}", result.errors);
            }
        }
    }

    #[test]
    fn should_not_hold_an_update_that_is_not_performed_to_the_cap() {
        let result = max_supply_update(false)
            .validate_structure_v0(
                &mut execution_context(PlatformVersion::latest()),
                &latest_with_a_tiny_compiled_size_cap(),
            )
            .expect("expected the check to run");
        assert!(result.is_valid(), "{:?}", result.errors);
    }
}
