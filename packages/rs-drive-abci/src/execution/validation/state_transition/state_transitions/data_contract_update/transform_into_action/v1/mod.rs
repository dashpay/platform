use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::EpochIndex;
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::prelude::{BlockHeight, ConsensusValidationResult, TimestampMillis};
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::PlatformVersion;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;

use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::state_transitions::data_contract_update::state::v0::DataContractUpdateStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::ValidationMode;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_update) trait DataContractUpdateStateTransitionTransformIntoActionV1
{
    fn transform_into_action_v1(
        &self,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DataContractUpdateStateTransitionTransformIntoActionV1 for DataContractUpdateTransition {
    /// v0, then, in check_tx and recheck, the compiled size cap.
    ///
    /// A block holds an update to the cap in state validation, which check_tx and recheck do not
    /// run, once the stored contract's creation fields, which the transition does not carry, are
    /// restored, and with the time fields of the block that includes it. check_tx sees neither:
    /// the contract may be created earlier in the same block, and the block is not yet known. So
    /// it measures the updated contract with all six time fields at their widest encodings,
    /// which no block can exceed, and charges that compile.
    ///
    /// From protocol version 16 the same measure also holds the update to `max_serialized_size`
    /// in schema form (`DataContractMaxSerializedSizeExceededError`, 10285). Both are upper
    /// bounds: an update within a few dozen bytes of either cap can be refused here and still be
    /// one a block would store, never the other way.
    fn transform_into_action_v1(
        &self,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let mut result = self.transform_into_action_v0(
            block_info,
            validation_mode,
            execution_context,
            platform_version,
        )?;

        if !matches!(
            validation_mode,
            ValidationMode::CheckTx | ValidationMode::RecheckTx
        ) {
            return Ok(result);
        }
        let Some(StateTransitionAction::DataContractUpdateAction(action)) = result.data.as_mut()
        else {
            return Ok(result);
        };

        // Measure the action itself so the fee estimate reuses its native validators.
        // They depend only on the schemas. Restore the block metadata before handling
        // either a refusal or an error from the size check.
        let contract = action.data_contract_mut();
        let created_at = contract.created_at();
        let updated_at = contract.updated_at();
        let created_at_block_height = contract.created_at_block_height();
        let updated_at_block_height = contract.updated_at_block_height();
        let created_at_epoch = contract.created_at_epoch();
        let updated_at_epoch = contract.updated_at_epoch();

        contract.set_created_at(Some(TimestampMillis::MAX));
        contract.set_updated_at(Some(TimestampMillis::MAX));
        contract.set_created_at_block_height(Some(BlockHeight::MAX));
        contract.set_updated_at_block_height(Some(BlockHeight::MAX));
        contract.set_created_at_epoch(Some(EpochIndex::MAX));
        contract.set_updated_at_epoch(Some(EpochIndex::MAX));

        let mut validation_operations = vec![];
        let measured =
            contract.validate_compiled_size(&mut validation_operations, platform_version);

        contract.set_created_at(created_at);
        contract.set_updated_at(updated_at);
        contract.set_created_at_block_height(created_at_block_height);
        contract.set_updated_at_block_height(updated_at_block_height);
        contract.set_created_at_epoch(created_at_epoch);
        contract.set_updated_at_epoch(updated_at_epoch);

        let compiled_size_result = measured?;
        execution_context.add_dpp_operations(validation_operations);
        if !compiled_size_result.is_valid() {
            let bump_action = StateTransitionAction::BumpIdentityDataContractNonceAction(
                BumpIdentityDataContractNonceAction::from_borrowed_data_contract_update_transition(
                    self,
                ),
            );
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                bump_action,
                compiled_size_result.errors,
            ));
        }

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_matches::assert_matches;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::prelude::IdentityNonce;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransitionV0;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::ProtocolError;
    use platform_version::DefaultForPlatformVersion;

    fn update_transition(platform_version: &PlatformVersion) -> DataContractUpdateTransition {
        let identity_contract_nonce = IdentityNonce::default();
        let mut data_contract = get_data_contract_fixture(
            None,
            identity_contract_nonce,
            platform_version.protocol_version,
        )
        .data_contract_owned();
        data_contract.set_version(2);
        DataContractUpdateTransitionV0 {
            identity_contract_nonce,
            data_contract:
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract"),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into()
    }

    fn transform(
        transition: &DataContractUpdateTransition,
        validation_mode: ValidationMode,
        platform_version: &PlatformVersion,
    ) -> ConsensusValidationResult<StateTransitionAction> {
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("failed to create execution context");
        transition
            .transform_into_action_v1(
                &BlockInfo::default(),
                validation_mode,
                &mut execution_context,
                platform_version,
            )
            .expect("failed to transform the transition")
    }

    fn compiled_size(contract: &DataContract, platform_version: &PlatformVersion) -> u32 {
        contract
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .expect("expected the contract to compile")
            .compiled_size as u32
    }

    #[test]
    fn should_keep_the_measured_validators_for_the_fee_estimate() {
        let latest = PlatformVersion::latest();
        let transition = update_transition(latest);
        // A cold build consults the base schema for required properties. Make that
        // lookup fail without changing which native validator slot is selected.
        let mut probe = latest.clone();
        probe
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .enrich_with_base_schema = 99;
        for mode in [ValidationMode::CheckTx, ValidationMode::RecheckTx] {
            let mut context =
                StateTransitionExecutionContext::default_for_platform_version(latest).unwrap();
            let cold = transition
                .transform_into_action_v0(&BlockInfo::default(), mode, &mut context, latest)
                .unwrap();
            let Some(StateTransitionAction::DataContractUpdateAction(cold)) = cold.data else {
                panic!("expected a contract update action");
            };
            assert_matches!(
                cold.data_contract_ref()
                    .document_type_validation_schema("indexedDocument", &probe),
                Err(ProtocolError::UnknownVersionMismatch { received: 99, .. })
            );
            let Some(StateTransitionAction::DataContractUpdateAction(measured)) =
                transform(&transition, mode, latest).data
            else {
                panic!("expected a measured contract update action");
            };
            measured
                .data_contract_ref()
                .document_type_validation_schema("indexedDocument", &probe)
                .expect("the fee estimate must reuse the validator built by the size check");
        }
    }

    #[test]
    fn should_preserve_update_bytes_and_charge_the_same_operations_as_measuring_a_copy() {
        let block = BlockInfo::default_with_height_and_time(12_345, 1_700_000_000_000);
        for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            let transition = update_transition(version);
            for mode in [ValidationMode::CheckTx, ValidationMode::RecheckTx] {
                let mut reference =
                    StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
                let original = transition
                    .transform_into_action_v0(&block, mode, &mut reference, version)
                    .unwrap();
                let Some(StateTransitionAction::DataContractUpdateAction(original)) = original.data
                else {
                    panic!("expected a contract update action");
                };
                let mut widest = original.data_contract_ref().clone();
                widest.set_created_at(Some(TimestampMillis::MAX));
                widest.set_updated_at(Some(TimestampMillis::MAX));
                widest.set_created_at_block_height(Some(BlockHeight::MAX));
                widest.set_updated_at_block_height(Some(BlockHeight::MAX));
                widest.set_created_at_epoch(Some(EpochIndex::MAX));
                widest.set_updated_at_epoch(Some(EpochIndex::MAX));
                let mut operations = vec![];
                let size = widest
                    .validate_compiled_size(&mut operations, version)
                    .unwrap();
                assert!(size.is_valid());
                reference.add_dpp_operations(operations);

                let mut context =
                    StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
                let measured = transition
                    .transform_into_action_v1(&block, mode, &mut context, version)
                    .unwrap();
                assert_eq!(measured.errors, size.errors);
                assert_eq!(context.operations_slice(), reference.operations_slice());
                let Some(StateTransitionAction::DataContractUpdateAction(measured)) = measured.data
                else {
                    panic!("expected a measured contract update action");
                };
                assert_eq!(
                    measured
                        .data_contract_ref()
                        .serialize_to_storage_bytes(version)
                        .unwrap(),
                    original
                        .data_contract_ref()
                        .serialize_to_storage_bytes(version)
                        .unwrap()
                );
            }
        }
    }

    /// check_tx and recheck measure the update with its time fields at their widest, which
    /// covers the contract as a block stores it whatever creation fields the stored contract
    /// holds and whichever block includes the update. They read no state, so a contract created
    /// earlier in the same block, absent here, is covered too.
    #[test]
    fn should_hold_an_update_to_the_compiled_size_cap_with_its_time_fields_at_their_widest() {
        for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
            check_compiled_size_cap(version);
        }
    }

    fn check_compiled_size_cap(version: &PlatformVersion) {
        let transition = update_transition(version);

        let Some(StateTransitionAction::DataContractUpdateAction(action)) =
            transform(&transition, ValidationMode::Validator, version).data
        else {
            panic!("expected a contract update action");
        };
        let mut as_stored = action.data_contract_ref().clone();
        as_stored.set_created_at(Some(1_700_000_000_000));
        as_stored.set_updated_at(Some(1_800_000_000_000));
        as_stored.set_created_at_block_height(Some(1_000_000));
        as_stored.set_updated_at_block_height(Some(2_000_000));
        as_stored.set_created_at_epoch(Some(1_000));
        as_stored.set_updated_at_epoch(Some(2_000));
        let as_stored = compiled_size(&as_stored, version);
        let mut widest = action.data_contract_ref().clone();
        widest.set_created_at(Some(TimestampMillis::MAX));
        widest.set_updated_at(Some(TimestampMillis::MAX));
        widest.set_created_at_block_height(Some(BlockHeight::MAX));
        widest.set_updated_at_block_height(Some(BlockHeight::MAX));
        widest.set_created_at_epoch(Some(EpochIndex::MAX));
        widest.set_updated_at_epoch(Some(EpochIndex::MAX));
        let widest = compiled_size(&widest, version);
        assert!(widest > as_stored);

        for validation_mode in [ValidationMode::CheckTx, ValidationMode::RecheckTx] {
            for (cap, refused) in [(as_stored, true), (widest - 1, true), (widest, false)] {
                let mut platform_version = version.clone();
                platform_version.system_limits.max_compiled_contract_size = Some(cap);
                let result = transform(&transition, validation_mode, &platform_version);
                if refused {
                    assert_matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::DataContractCompiledMaxSizeExceededError(error)
                        )] if error.compiled_size() == u64::from(widest)
                    );
                    assert_matches!(
                        result.data,
                        Some(StateTransitionAction::BumpIdentityDataContractNonceAction(
                            _
                        ))
                    );
                } else {
                    assert_matches!(result.errors.as_slice(), []);
                    assert_matches!(
                        result.data,
                        Some(StateTransitionAction::DataContractUpdateAction(_))
                    );
                }
            }
        }
    }

    /// A block checks the cap in state validation, and the verification helper's no-validation
    /// transform checks nothing: v1 is v0 there.
    #[test]
    fn should_not_check_the_compiled_size_outside_check_tx_and_recheck() {
        let latest = PlatformVersion::latest();
        let transition = update_transition(latest);
        let mut platform_version = latest.clone();
        platform_version.system_limits.max_compiled_contract_size = Some(1);
        for validation_mode in [ValidationMode::Validator, ValidationMode::NoValidation] {
            let result = transform(&transition, validation_mode, &platform_version);
            assert_matches!(result.errors.as_slice(), []);
            assert_matches!(
                result.data,
                Some(StateTransitionAction::DataContractUpdateAction(_))
            );
        }
    }
}
