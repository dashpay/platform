use crate::execution::validation::state_transition::state_transitions::data_contract_common::is_contract_itself::is_contract_itself;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::non_transferable_token_cost::external_non_transferable_token_cost_error;
use crate::error::Error;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::check_tx_schema_depth::validate_document_schemas_depth_for_check_tx;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::ConsensusError;
use dpp::consensus::basic::BasicError;
use dpp::block::block_info::BlockInfo;
use std::collections::BTreeSet;

use dpp::consensus::state::data_contract::data_contract_already_present_error::DataContractAlreadyPresentError;
use dpp::consensus::state::data_contract::data_contract_not_found_error::DataContractNotFoundError;
use dpp::consensus::state::group::IdentityMemberOfGroupNotFoundError;
use dpp::consensus::state::identity::identity_for_token_configuration_not_found_error::{
    IdentityInTokenConfigurationNotFoundError, TokenConfigurationIdentityContext,
};
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::state::token::{
    InvalidTokenPositionStateError, PreProgrammedDistributionTimestampInPastError,
};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v1::TokenConfigurationV1Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::methods::v0::TokenPerpetualDistributionV0Accessors;
use dpp::data_contract::associated_token::token_pre_programmed_distribution::accessors::v0::TokenPreProgrammedDistributionV0Methods;
use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
use dpp::data_contract::document_type::accessors::DocumentTypeV1Getters;
use dpp::data_contract::group::accessors::v0::GroupV0Getters;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::ProtocolError;

use crate::error::execution::ExecutionError;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::ValidationMode;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::contract::data_contract_create::DataContractCreateTransitionAction;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::execution::validation::state_transition::common::validate_non_masternode_identity_exists::validate_non_masternode_identity_exists;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_create) trait DataContractCreateStateTransitionStateValidationV0 {
    fn validate_state_v0<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;

    fn transform_into_action_v0<C: CoreRPCLike>(
        &self,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DataContractCreateStateTransitionStateValidationV0 for DataContractCreateTransition {
    fn validate_state_v0<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let action = self.transform_into_action_v0::<C>(
            block_info,
            validation_mode,
            execution_context,
            platform_version,
        )?;

        if !action.is_valid() {
            return Ok(action);
        }

        let mut validated_identities = BTreeSet::new();

        for (position, group) in self.data_contract().groups() {
            for member_identity_id in group.members().keys() {
                if !validated_identities.contains(member_identity_id) {
                    let identity_exists = validate_non_masternode_identity_exists(
                        platform.drive,
                        member_identity_id,
                        execution_context,
                        tx,
                        platform_version,
                    )?;

                    if !identity_exists {
                        return Ok(ConsensusValidationResult::new_with_data_and_errors(
                            StateTransitionAction::BumpIdentityNonceAction(
                                BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(self),
                            ),
                            vec![StateError::IdentityMemberOfGroupNotFoundError(
                                IdentityMemberOfGroupNotFoundError::new(
                                    self.data_contract().id(),
                                    *position,
                                    *member_identity_id,
                                ),
                            )
                                .into()],
                        ));
                    } else {
                        validated_identities.insert(*member_identity_id);
                    }
                }
            }
        }

        // Validate token distribution rules
        for (position, config) in self.data_contract().tokens() {
            // We validate that if for any change control rule set to an identity that that identity exists
            // and can sign state transition (not an evonode identity)
            for (name, change_control_rules) in config.all_change_control_rules() {
                if let AuthorizedActionTakers::Identity(identity_id) =
                    change_control_rules.authorized_to_make_change_action_takers()
                {
                    // we need to make sure this identity exists
                    if !validated_identities.contains(identity_id)
                        && !is_contract_itself(
                            identity_id,
                            self.data_contract().id(),
                            platform_version,
                        )
                    {
                        let identity_exists = validate_non_masternode_identity_exists(
                            platform.drive,
                            identity_id,
                            execution_context,
                            tx,
                            platform_version,
                        )?;

                        if !identity_exists {
                            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                                StateTransitionAction::BumpIdentityNonceAction(
                                    BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(self),
                                ),
                                vec![StateError::IdentityInTokenConfigurationNotFoundError(
                                    IdentityInTokenConfigurationNotFoundError::new(
                                        self.data_contract().id(),
                                        *position,
                                        TokenConfigurationIdentityContext::ChangeControlRule(name.to_string()),
                                        *identity_id,
                                    ),
                                )
                                    .into()],
                            ));
                        } else {
                            validated_identities.insert(*identity_id);
                        }
                    }
                }
            }
            // We validate that if we set a minting distribution that this identity exists
            // It can be an evonode, so we just use the balance as a check

            if let Some(minting_recipient) = config
                .distribution_rules()
                .new_tokens_destination_identity()
            {
                if !validated_identities.contains(minting_recipient)
                    && !is_contract_itself(
                        minting_recipient,
                        self.data_contract().id(),
                        platform_version,
                    )
                {
                    let identity_exists = validate_identity_exists(
                        platform.drive,
                        minting_recipient,
                        execution_context,
                        tx,
                        platform_version,
                    )?;

                    if !identity_exists {
                        return Ok(ConsensusValidationResult::new_with_data_and_errors(
                            StateTransitionAction::BumpIdentityNonceAction(
                                BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(
                                    self,
                                ),
                            ),
                            vec![StateError::IdentityInTokenConfigurationNotFoundError(
                                IdentityInTokenConfigurationNotFoundError::new(
                                    self.data_contract().id(),
                                    *position,
                                    TokenConfigurationIdentityContext::DefaultMintingRecipient,
                                    *minting_recipient,
                                ),
                            )
                                .into()],
                        ));
                    } else {
                        validated_identities.insert(*minting_recipient);
                    }
                }
            }

            if let Some(distribution) = config.distribution_rules().perpetual_distribution() {
                if let TokenDistributionRecipient::Identity(identifier) =
                    distribution.distribution_recipient()
                {
                    if !validated_identities.contains(&identifier) {
                        let identity_exists = validate_identity_exists(
                            platform.drive,
                            &identifier,
                            execution_context,
                            tx,
                            platform_version,
                        )?;

                        if !identity_exists {
                            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                                StateTransitionAction::BumpIdentityNonceAction(
                                    BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(
                                        self,
                                    ),
                                ),
                                vec![StateError::IdentityInTokenConfigurationNotFoundError(
                                    IdentityInTokenConfigurationNotFoundError::new(
                                        self.data_contract().id(),
                                        *position,
                                        TokenConfigurationIdentityContext::PerpetualDistributionRecipient,
                                        identifier,
                                    ),
                                )
                                    .into()],
                            ));
                        } else {
                            validated_identities.insert(identifier);
                        }
                    }
                }
            }

            if let Some(distribution) = config.distribution_rules().pre_programmed_distribution() {
                if let Some((timestamp, _)) = distribution.distributions().iter().next() {
                    if timestamp < &block_info.time_ms {
                        return Ok(ConsensusValidationResult::new_with_data_and_errors(
                            StateTransitionAction::BumpIdentityNonceAction(
                                BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(self),
                            ),
                            vec![StateError::PreProgrammedDistributionTimestampInPastError(
                                PreProgrammedDistributionTimestampInPastError::new(self.data_contract().id(), *position, *timestamp, block_info.time_ms),
                            )
                                .into()],
                        ));
                    }
                }
                for distribution in distribution.distributions().values() {
                    for identifier in distribution.keys() {
                        if !validated_identities.contains(identifier) {
                            let identity_exists = validate_identity_exists(
                                platform.drive,
                                identifier,
                                execution_context,
                                tx,
                                platform_version,
                            )?;

                            if !identity_exists {
                                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                                    StateTransitionAction::BumpIdentityNonceAction(
                                        BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(
                                            self,
                                        ),
                                    ),
                                    vec![StateError::IdentityInTokenConfigurationNotFoundError(
                                        IdentityInTokenConfigurationNotFoundError::new(
                                            self.data_contract().id(),
                                            *position,
                                            TokenConfigurationIdentityContext::PreProgrammedDistributionRecipient,
                                            *identifier,
                                        ),
                                    )
                                        .into()],
                                ));
                            } else {
                                validated_identities.insert(*identifier);
                            }
                        }
                    }
                }
            }
        }

        let contract_fetch_info = platform.drive.get_contract_with_fetch_info_and_fee(
            self.data_contract().id().to_buffer(),
            Some(&block_info.epoch),
            false,
            tx,
            platform_version,
        )?;

        let fee = contract_fetch_info.0.ok_or(Error::Execution(
            ExecutionError::CorruptedCodeExecution(
                "fee must exist in validate state for data contract create transition",
            ),
        ))?;

        // We add the cost for fetching the contract even if the contract doesn't exist or was in cache
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));

        // Data contract shouldn't exist
        if contract_fetch_info.1.is_some() {
            let bump_action = StateTransitionAction::BumpIdentityNonceAction(
                BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(self),
            );

            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_action,
                vec![StateError::DataContractAlreadyPresentError(
                    DataContractAlreadyPresentError::new(self.data_contract().id().to_owned()),
                )
                .into()],
            ));
        }

        // now we need to validate that all documents with token costs using external tokens
        // point to tokens that actually exist
        if let StateTransitionAction::DataContractCreateAction(create_action) =
            action.data_as_borrowed()?
        {
            // this should always be the case, except if we already have a bump action,
            // in which case we don't need to validate anymore
            for document_type in create_action.data_contract_ref().document_types().values() {
                for (contract_id, token_positions) in
                    document_type.all_external_token_costs_contract_tokens()
                {
                    let contract_fetch_info = platform.drive.get_contract_with_fetch_info_and_fee(
                        contract_id.to_buffer(),
                        Some(&block_info.epoch),
                        false,
                        tx,
                        platform_version,
                    )?;

                    let fee =
                        contract_fetch_info
                            .0
                            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                            "fee must exist in validate state for data contract create transition",
                        )))?;

                    // We add the cost for fetching the contract even if the contract doesn't exist or was in cache
                    execution_context
                        .add_operation(ValidationOperation::PrecalculatedOperation(fee));

                    // Data contract should exist
                    if let Some(fetch_info) = contract_fetch_info.1 {
                        let contract_tokens = fetch_info.contract.tokens();
                        for token_position in &token_positions {
                            let error: ConsensusError = match contract_tokens.get(token_position) {
                                None => StateError::InvalidTokenPositionStateError(
                                    InvalidTokenPositionStateError::new(
                                        contract_tokens.last_key_value().map(
                                            |(token_contract_position, _)| *token_contract_position,
                                        ),
                                        *token_position,
                                    ),
                                )
                                .into(),
                                // An external token cost always pays the contract owner (an
                                // external burn is refused when the schema is parsed), which a
                                // non-transferable token forbids. Inert before protocol version
                                // 14: only a format 1 token configuration is non-transferable, and
                                // the pre-activation gate refuses that format on every earlier
                                // version, so no stored contract an earlier version reads here
                                // holds one.
                                Some(configuration) if !configuration.is_transferable() => {
                                    external_non_transferable_token_cost_error(
                                        document_type,
                                        contract_id,
                                        *token_position,
                                    )
                                }
                                Some(_) => continue,
                            };
                            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                                StateTransitionAction::BumpIdentityNonceAction(
                                    BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(self),
                                ),
                                vec![error],
                            ));
                        }
                    } else {
                        let bump_action = StateTransitionAction::BumpIdentityNonceAction(
                            BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(
                                self,
                            ),
                        );

                        return Ok(ConsensusValidationResult::new_with_data_and_errors(
                            bump_action,
                            vec![StateError::DataContractNotFoundError(
                                DataContractNotFoundError::new(contract_id),
                            )
                            .into()],
                        ));
                    }
                }
            }
        }

        Ok(action)
    }

    fn transform_into_action_v0<C: CoreRPCLike>(
        &self,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let mut validation_operations = vec![];

        // The transformation of the state transition into the state transition action will transform
        // The contract in serialized form into it's execution form
        let full_validation =
            validation_mode.should_fully_validate_contract_on_transform_into_action();
        let result = validate_document_schemas_depth_for_check_tx(
            self.data_contract(),
            validation_mode,
            platform_version,
        )
        .and_then(|()| match validation_mode {
            // A mempool builds the contract without validation, and stops once its document
            // types compile past the cap a block holds it to, which a block refuses after
            // building it whole. Edited in place: check_tx and recheck decide no block, and
            // where a block holds no contract to a compiled size the build is whole, as before
            ValidationMode::CheckTx | ValidationMode::RecheckTx => {
                DataContractCreateTransitionAction::try_from_borrowed_transition_for_mempool(
                    self,
                    block_info,
                    &mut validation_operations,
                    platform_version,
                )
            }
            ValidationMode::Validator | ValidationMode::NoValidation => {
                DataContractCreateTransitionAction::try_from_borrowed_transition(
                    self,
                    block_info,
                    full_validation,
                    &mut validation_operations,
                    platform_version,
                )
            }
        })
        .and_then(|action| {
            // A parse that does not validate (check tx) skips the caps on a private type's
            // entries and buckets, whose stores the fee estimate prices: held to them here, as
            // registration holds them. Edited in place: no type is private before protocol
            // version 15, none has more than one bucket before 16, and a block's parse, which
            // validates, refused any type over a cap already
            action
                .data_contract_ref()
                .ensure_private_document_limits(platform_version)?;
            // A contract stored compiled must fit its cap, measured on the action's contract,
            // with the fields the action adds, so check_tx refuses it as a block does. The
            // compile is charged. Edited in place: through protocol version 14, which stores
            // no contract compiled, this refuses, compiles and charges nothing
            action
                .data_contract_ref()
                .ensure_compiled_size(&mut validation_operations, platform_version)?;
            // A document type summing a property it lists as transient is refused on the
            // contract registration would store, after the parse, so parsing a contract stored
            // earlier, as decoding a document with its contract does, never refuses it. Edited
            // in place: the method's gate, `validate_no_transient_summed_property`, is `None`
            // before protocol version 15, so it refuses nothing there
            action
                .data_contract_ref()
                .validate_no_transient_summed_property(platform_version)?;
            action
                .data_contract_ref()
                .validate_distinct_index_properties(platform_version)?;
            // Edited in place: the method's gate, `validate_other_contracts_named`, is `None`
            // before protocol version 16, so it refuses nothing there
            action
                .data_contract_ref()
                .validate_other_contracts_named(platform_version)?;
            Ok(action)
        });

        execution_context.add_dpp_operations(validation_operations);

        // Return validation result if any consensus errors happened
        // during data contract validation
        match result {
            // Refused by `check_tx` too, from the transition alone: a block holding it is
            // refused, not paid for, so that no proposer is paid to include what every mempool
            // refuses. Edited in place: the refusal exists from protocol version 16 alone,
            // where a contract's document types are first held to what they expand to
            Err(ProtocolError::ConsensusError(consensus_error))
                if matches!(
                    consensus_error.as_ref(),
                    ConsensusError::BasicError(
                        BasicError::DataContractExpandedDefinitionsSizeExceededError(_)
                    )
                ) =>
            {
                Ok(ConsensusValidationResult::new_with_errors(vec![
                    *consensus_error,
                ]))
            }
            Err(ProtocolError::ConsensusError(consensus_error)) => {
                let bump_action = StateTransitionAction::BumpIdentityNonceAction(
                    BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(self),
                );

                Ok(ConsensusValidationResult::new_with_data_and_errors(
                    bump_action,
                    vec![*consensus_error],
                ))
            }
            Err(protocol_error) => Err(protocol_error.into()),
            Ok(create_action) => {
                let action: StateTransitionAction = create_action.into();
                Ok(action.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::edit_carried_schemas;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::errors::DataContractError;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::platform_value::{platform_value, Value};
    use dpp::prelude::IdentityNonce;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::validation::operations::ProtocolValidationOperation;
    use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceActionAccessorsV0;
    use platform_version::{DefaultForPlatformVersion, TryIntoPlatformVersioned};

    mod validate_state_v0 {
        use super::*;

        #[test]
        fn should_return_invalid_result_when_transform_into_action_failed_v7() {
            let platform_version = PlatformVersion::get(7).expect("expected version 7");
            let identity_nonce = IdentityNonce::default();

            let platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let identity_id = data_contract.owner_id();

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("failed to apply contract");

            let mut data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            // Make the contract invalid
            let DataContractInSerializationFormat::V0(ref mut contract) =
                data_contract_for_serialization
            else {
                panic!("expected serialization version 0")
            };

            contract
                .document_schemas
                .insert("invalidType".to_string(), Value::Null);

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let state = platform.state.load_full();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .validate_state_v0::<MockCoreRPCLike>(
                    &platform_ref,
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    None,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate advanced structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )
                )] if message == "document schema must be an object: structure error: value is not a map"
            );

            assert_matches!(
                result.data,
                Some(StateTransitionAction::BumpIdentityNonceAction(action)) if action.identity_id() == identity_id && action.identity_nonce() == identity_nonce
            );

            // We have tons of operations here so not sure if we want to assert all of them
            assert!(!execution_context.operations_slice().is_empty());
        }

        #[test]
        fn should_return_invalid_result_when_required_since_reached_through_a_ref_exceeds_the_contract_version(
        ) {
            // The create-time basic-structure check scans only raw top-level
            // property JSON, so a `requiredSince` annotation hidden behind
            // `$ref` slips past it. Contract deserialization enforces the
            // invariant on parsed properties instead, and its failure must be
            // classified as a consensus error converted to a nonce bump —
            // never as an execution error, which would abort processing.
            let platform_version = PlatformVersion::latest();
            let identity_nonce = IdentityNonce::default();

            let platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let identity_id = data_contract.owner_id();

            let mut data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            // Schemas, or the typed definitions a transition carries from protocol version 16
            edit_carried_schemas(
                &mut data_contract_for_serialization,
                |schemas, schema_defs| {
                    schema_defs.get_or_insert_with(Default::default).insert(
                        "annotated".to_string(),
                        platform_value!({
                            "type": "string",
                            "maxLength": 60_u32,
                            "requiredSince": 2_u32,
                        }),
                    );
                    schemas.insert(
                        "note".to_string(),
                        platform_value!({
                            "type": "object",
                            "properties": {
                                "message": {"$ref": "#/$defs/annotated", "position": 0_u32},
                            },
                            "required": ["message"],
                            "additionalProperties": false
                        }),
                    );
                },
                platform_version,
            );

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let state = platform.state.load_full();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .validate_state_v0::<MockCoreRPCLike>(
                    &platform_ref,
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    None,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate state");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::DataContractInvalidRequiredFieldsUpdateError(e)
                )] if e.document_type() == "note"
                    && e.details().contains("requiredSince 2 which exceeds the contract version 1")
            );

            assert_matches!(
                result.data,
                Some(StateTransitionAction::BumpIdentityNonceAction(action))
                if action.identity_id() == identity_id && action.identity_nonce() == identity_nonce
            );
        }

        #[test]
        fn should_return_invalid_result_when_transform_into_action_failed_latest() {
            // Pinned to protocol version 15, the last one whose transitions carry schemas: the
            // schema made invalid here is `null`, which no typed definition holds, so from
            // protocol version 16 no transition can carry it.
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let identity_nonce = IdentityNonce::default();

            let platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let identity_id = data_contract.owner_id();

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("failed to apply contract");

            let mut data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            // Make the contract invalid
            let DataContractInSerializationFormat::V1(ref mut contract) =
                data_contract_for_serialization
            else {
                panic!("expected serialization version 1")
            };

            contract
                .document_schemas
                .insert("invalidType".to_string(), Value::Null);

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let state = platform.state.load_full();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .validate_state_v0::<MockCoreRPCLike>(
                    &platform_ref,
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    None,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate advanced structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )
                )] if message == "document schema must be an object: structure error: value is not a map"
            );

            assert_matches!(
                result.data,
                Some(StateTransitionAction::BumpIdentityNonceAction(action)) if action.identity_id() == identity_id && action.identity_nonce() == identity_nonce
            );

            // We have tons of operations here so not sure if we want to assert all of them
            assert!(!execution_context.operations_slice().is_empty());
        }

        #[test]
        fn should_return_invalid_result_when_contract_with_specified_id_already_exists() {
            let platform_version = PlatformVersion::latest();
            let identity_nonce = IdentityNonce::default();

            let platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let identity_id = data_contract.owner_id();
            let data_contract_id = data_contract.id();

            platform
                .drive
                .apply_contract(
                    &data_contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("failed to apply contract");

            let data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let state = platform.state.load_full();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .validate_state_v0::<MockCoreRPCLike>(
                    &platform_ref,
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    None,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate advanced structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::StateError(StateError::DataContractAlreadyPresentError(e))] if *e.data_contract_id() == data_contract_id
            );

            assert_matches!(
                result.data,
                Some(StateTransitionAction::BumpIdentityNonceAction(action))
                if action.identity_id() == identity_id && action.identity_nonce() == identity_nonce
            );

            // We have tons of operations here so not sure if we want to assert all of them
            assert!(!execution_context.operations_slice().is_empty());
        }

        #[test]
        fn should_pass_when_data_contract_valid_and_does_not_exist() {
            let platform_version = PlatformVersion::latest();
            let identity_nonce = IdentityNonce::default();

            let platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let data_contract_id = data_contract.id();

            let data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let state = platform.state.load_full();

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .validate_state_v0::<MockCoreRPCLike>(
                    &platform_ref,
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    None,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate advanced structure");

            assert_matches!(result.errors.as_slice(), []);

            assert_matches!(
                result.data,
                Some(StateTransitionAction::DataContractCreateAction(action)) if action.data_contract_ref().id() == data_contract_id
            );

            // We have tons of operations here so not sure if we want to assert all of them
            assert!(!execution_context.operations_slice().is_empty());
        }
    }

    mod transform_into_action_v0 {
        use super::*;

        #[test]
        fn should_return_invalid_result_if_data_contract_is_not_valid() {
            // Pinned to protocol version 15, the last one whose transitions carry schemas: the
            // schema made invalid here is `null`, which no typed definition holds, so from
            // protocol version 16 no transition can carry it.
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
            let identity_nonce = IdentityNonce::default();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let identity_id = data_contract.owner_id();

            let mut data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            // Make the contract invalid
            let DataContractInSerializationFormat::V1(ref mut contract) =
                data_contract_for_serialization
            else {
                panic!("expected serialization version 1")
            };

            contract
                .document_schemas
                .insert("invalidType".to_string(), Value::Null);

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let result = transition
                .transform_into_action_v0::<MockCoreRPCLike>(
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate advanced structure");

            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ContractError(
                        DataContractError::InvalidContractStructure(message)
                    )
                )] if message == "document schema must be an object: structure error: value is not a map"
            );

            assert_matches!(
                result.data,
                Some(StateTransitionAction::BumpIdentityNonceAction(action)) if action.identity_id() == identity_id && action.identity_nonce() == identity_nonce
            );

            // We have tons of operations here so not sure if we want to assert all of them
            assert!(!execution_context.operations_slice().is_empty());
        }

        /// From protocol version 16 a created contract is carried as typed definitions and
        /// stored as them alone. It is held to `max_serialized_size` on the bytes it is stored
        /// as, and to `max_compiled_contract_size` on those bytes plus the bytes its document
        /// types compile to, though nothing compiled is stored for it: in check_tx, which
        /// parses without full validation, as in a block. A lowered cap stands for a contract
        /// over it. Over both, a block refuses the contract for the first; check_tx stops
        /// building it once its document types compile past the second, before the contract
        /// can be measured for the first, and refuses it for the second.
        #[test]
        fn should_refuse_in_check_tx_a_contract_stored_as_definitions_over_either_size_cap() {
            let identity_nonce = IdentityNonce::default();
            let data_contract = get_data_contract_fixture(
                None,
                identity_nonce,
                PlatformVersion::latest().protocol_version,
            )
            .data_contract_owned();
            let identity_id = data_contract.owner_id();
            let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &data_contract,
                PlatformVersion::latest(),
            )
            .expect("failed to convert data contract");
            assert_matches!(carried, DataContractInSerializationFormat::V3(_));
            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: carried,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut compiled_cap_lowered = PlatformVersion::latest().clone();
            compiled_cap_lowered
                .system_limits
                .max_compiled_contract_size = Some(100);
            let mut serialized_cap_lowered = PlatformVersion::latest().clone();
            serialized_cap_lowered
                .dpp
                .contract_versions
                .max_serialized_size = 100;
            let mut both_caps_lowered = serialized_cap_lowered.clone();
            both_caps_lowered.system_limits.max_compiled_contract_size = Some(100);
            for validation_mode in [ValidationMode::CheckTx, ValidationMode::Validator] {
                let transform = |platform_version: &PlatformVersion| {
                    let mut execution_context =
                        StateTransitionExecutionContext::default_for_platform_version(
                            platform_version,
                        )
                        .expect("failed to create execution context");
                    transition
                        .transform_into_action_v0::<MockCoreRPCLike>(
                            &BlockInfo::default(),
                            validation_mode,
                            &mut execution_context,
                            platform_version,
                        )
                        .expect("failed to transform the transition")
                };

                // At the caps of the version the contract is admitted
                let result = transform(PlatformVersion::latest());
                assert!(result.errors.is_empty(), "{validation_mode:?}: {result:?}");
                assert_matches!(
                    result.data,
                    Some(StateTransitionAction::DataContractCreateAction(_)),
                    "{validation_mode:?}"
                );

                let result = transform(&compiled_cap_lowered);
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DataContractCompiledMaxSizeExceededError(error)
                    )] if error.max_compiled_size() == 100,
                    "{validation_mode:?}"
                );
                assert_matches!(
                    result.data,
                    Some(StateTransitionAction::BumpIdentityNonceAction(action)) if action.identity_id() == identity_id
                );

                for platform_version in [&serialized_cap_lowered, &both_caps_lowered] {
                    let result = transform(platform_version);
                    if validation_mode == ValidationMode::CheckTx
                        && std::ptr::eq(platform_version, &both_caps_lowered)
                    {
                        assert_matches!(
                            result.errors.as_slice(),
                            [ConsensusError::BasicError(
                                BasicError::DataContractCompiledMaxSizeExceededError(error)
                            )] if error.max_compiled_size() == 100
                        );
                    } else {
                        assert_matches!(
                            result.errors.as_slice(),
                            [ConsensusError::BasicError(
                                BasicError::DataContractMaxSerializedSizeExceededError(error)
                            )] if error.max_serialized_size() == 100,
                            "{validation_mode:?}"
                        );
                    }
                    assert_matches!(
                        result.data,
                        Some(StateTransitionAction::BumpIdentityNonceAction(action)) if action.identity_id() == identity_id
                    );
                }
            }
        }

        /// A contract compiled over its cap is the transition's error in check_tx, which parses
        /// without full validation, as in a block: a lowered cap stands for a contract over it.
        /// Pinned to protocol version 15, the last at which a created contract is stored
        /// compiled: from protocol version 16 it is stored as its typed definitions.
        #[test]
        fn should_refuse_in_check_tx_a_contract_compiled_over_the_cap() {
            let mut platform_version = PlatformVersion::get(15)
                .expect("expected protocol version 15")
                .clone();
            platform_version.system_limits.max_compiled_contract_size = Some(100);
            let identity_nonce = IdentityNonce::default();
            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();
            let identity_id = data_contract.owner_id();
            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract:
                    DataContractInSerializationFormat::try_from_data_contract_for_transition(
                        &data_contract,
                        &platform_version,
                    )
                    .expect("failed to convert data contract"),
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            for validation_mode in [ValidationMode::CheckTx, ValidationMode::Validator] {
                let mut execution_context =
                    StateTransitionExecutionContext::default_for_platform_version(
                        &platform_version,
                    )
                    .expect("failed to create execution context");
                let result = transition
                    .transform_into_action_v0::<MockCoreRPCLike>(
                        &BlockInfo::default(),
                        validation_mode,
                        &mut execution_context,
                        &platform_version,
                    )
                    .expect("failed to transform the transition");

                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DataContractCompiledMaxSizeExceededError(error)
                    )] if error.max_compiled_size() == 100,
                    "{validation_mode:?}"
                );
                assert_matches!(
                    result.data,
                    Some(StateTransitionAction::BumpIdentityNonceAction(action)) if action.identity_id() == identity_id
                );
            }
        }

        /// Edited in place: at protocol version 14, the last that selects this transform without
        /// storing contracts compiled, a contract over the compiled size cap is neither refused
        /// nor compiled and charged, in check_tx or in a block.
        #[test]
        fn should_not_check_the_compiled_size_at_protocol_version_14() {
            let mut platform_version = PlatformVersion::get(14)
                .expect("expected protocol version 14")
                .clone();
            platform_version.system_limits.max_compiled_contract_size = Some(100);
            let identity_nonce = IdentityNonce::default();
            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();
            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract
                    .try_into_platform_versioned(&platform_version)
                    .expect("failed to convert data contract"),
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            for validation_mode in [ValidationMode::CheckTx, ValidationMode::Validator] {
                let mut execution_context =
                    StateTransitionExecutionContext::default_for_platform_version(
                        &platform_version,
                    )
                    .expect("failed to create execution context");
                let result = transition
                    .transform_into_action_v0::<MockCoreRPCLike>(
                        &BlockInfo::default(),
                        validation_mode,
                        &mut execution_context,
                        &platform_version,
                    )
                    .expect("failed to transform the transition");

                assert_matches!(result.errors.as_slice(), [], "{validation_mode:?}");
                assert_matches!(
                    result.data,
                    Some(StateTransitionAction::DataContractCreateAction(_))
                );
                assert!(!execution_context
                    .operations_slice()
                    .iter()
                    .any(|operation| matches!(
                        operation,
                        ValidationOperation::Protocol(
                            ProtocolValidationOperation::ContractCompiledSizeValidation(_)
                        )
                    )));
            }
        }

        #[test]
        fn should_pass_when_data_contract_is_valid() {
            let platform_version = PlatformVersion::latest();
            let identity_nonce = IdentityNonce::default();

            let data_contract =
                get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                    .data_contract_owned();

            let data_contract_id = data_contract.id();

            let data_contract_for_serialization =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract");

            let transition: DataContractCreateTransition = DataContractCreateTransitionV0 {
                data_contract: data_contract_for_serialization,
                identity_nonce,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            }
            .into();

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("failed to create execution context");

            let result = transition
                .transform_into_action_v0::<MockCoreRPCLike>(
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    &mut execution_context,
                    platform_version,
                )
                .expect("failed to validate advanced structure");

            assert_matches!(result.errors.as_slice(), []);

            assert_matches!(
                result.data,
                Some(StateTransitionAction::DataContractCreateAction(action)) if action.data_contract_ref().id() == data_contract_id
            );

            // We have tons of operations here so not sure if we want to assert all of them
            assert!(!execution_context.operations_slice().is_empty());
        }
    }
}

#[cfg(test)]
mod definitions_without_document_types_billing_tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use assert_matches::assert_matches;
    use dpp::consensus::basic::BasicError;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
    use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::TokenConfigurationConventionV0Getters;
    use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
    use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
    use dpp::data_contract::document_type::definition::SchemaDefinitions;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::platform_value::{platform_value, Value};
    use dpp::prelude::IdentityNonce;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::validation::operations::ProtocolValidationOperation;
    use platform_version::DefaultForPlatformVersion;
    use std::collections::BTreeMap;

    /// A create at protocol version 16 of a contract of one token and no document type, whose
    /// `$defs` hold `word`, with the bytes those definitions encode to.
    fn create_of_tokens_alone(word: Value) -> (DataContractCreateTransition, u64) {
        let platform_version = PlatformVersion::latest();
        let identity_nonce = IdentityNonce::default();
        let contract =
            get_data_contract_fixture(None, identity_nonce, platform_version.protocol_version)
                .data_contract_owned();
        let mut carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &contract,
            platform_version,
        )
        .expect("expected the fixture to convert");
        let DataContractInSerializationFormat::V3(v3) = &mut carried else {
            panic!("expected the latest version to carry typed definitions");
        };
        let definitions = SchemaDefinitions::try_from_schema_defs(
            &BTreeMap::from([("word".to_string(), word)]),
            platform_version,
        )
        .expect("expected the definition to read");
        let size = dpp::bincode::encode_to_vec(&definitions, PLATFORM_BINCODE_CONFIG)
            .expect("expected the definitions to encode")
            .len() as u64;
        v3.document_definitions = BTreeMap::new();
        v3.definitions = Some(definitions);
        let mut token = TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        token.conventions_mut().localizations_mut().insert(
            "en".to_string(),
            TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
                should_capitalize: true,
                singular_form: "test".to_string(),
                plural_form: "tests".to_string(),
            }),
        );
        v3.tokens.insert(0, token);
        let transition = DataContractCreateTransitionV0 {
            data_contract: carried,
            identity_nonce,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();
        (transition, size)
    }

    /// The `$defs` of a contract of tokens alone are checked at registration as a first
    /// document type would check them, and billed as a document type is: the operations a
    /// block charges for the transition hold one size operation of the bytes the definitions
    /// encode to, on a refusal, which bumps the nonce and is paid, as on an acceptance.
    #[test]
    fn should_charge_the_check_of_definitions_without_document_types_whether_refused_or_not() {
        let platform_version = PlatformVersion::latest();
        for (word, admitted) in [
            (platform_value!({ "type": "string", "maxLength": 5 }), true),
            (platform_value!({ "type": "string", "maxBytes": 0 }), false),
        ] {
            let (transition, size) = create_of_tokens_alone(word);
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("expected an execution context");
            let result = transition
                .transform_into_action_v0::<MockCoreRPCLike>(
                    &BlockInfo::default(),
                    ValidationMode::Validator,
                    &mut execution_context,
                    platform_version,
                )
                .expect("expected the transition to transform");
            if admitted {
                assert_matches!(result.errors.as_slice(), []);
                assert_matches!(
                    result.data,
                    Some(StateTransitionAction::DataContractCreateAction(_))
                );
            } else {
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidDocumentTypeDefinitionError(_)
                    )]
                );
                assert_matches!(
                    result.data,
                    Some(StateTransitionAction::BumpIdentityNonceAction(_))
                );
            }
            let sizes: Vec<u64> = execution_context
                .operations_slice()
                .iter()
                .filter_map(|operation| match operation {
                    ValidationOperation::Protocol(
                        ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size),
                    ) => Some(*size),
                    _ => None,
                })
                .collect();
            assert_eq!(sizes, vec![size], "admitted: {admitted}");
        }
    }
}
