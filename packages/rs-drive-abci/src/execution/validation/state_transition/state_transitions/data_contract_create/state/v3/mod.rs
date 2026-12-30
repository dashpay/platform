use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::contract_moderation::ContractFeeShareIdentityNotFoundError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::identifier::Identifier;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceAction;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::execution::validation::state_transition::state_transitions::data_contract_create::state::v2::DataContractCreateStateTransitionStateValidationV2;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_create) trait DataContractCreateStateTransitionStateValidationV3
{
    fn validate_state_v3<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DataContractCreateStateTransitionStateValidationV3 for DataContractCreateTransition {
    /// v2, then every identity the contract's fee shares declaration (`config.feeShares`)
    /// allocates shares to must exist. A share pays its holder out of the contract's owner
    /// fee pot, and a payout to an identity that does not exist is a write Drive cannot apply,
    /// so the identities are looked up here, where the holdings are about to be stored. At most
    /// `max_contract_fee_share_allocations` lookups, each billed; a miss is paid and bumps the
    /// identity nonce, like the other refusals of the state.
    ///
    /// A contract declaring no fee shares is judged as by v2, with no read added. No protocol
    /// version admits a contract that declares fee shares yet.
    fn validate_state_v3<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let action = self.validate_state_v2(
            platform,
            block_info,
            validation_mode,
            tx,
            execution_context,
            platform_version,
        )?;

        if !action.is_valid() {
            return Ok(action);
        }

        let (contract_id, allocated) = {
            let StateTransitionAction::DataContractCreateAction(create_action) =
                action.data_as_borrowed()?
            else {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "a valid data contract create state validation must contain a create action",
                )));
            };
            let contract = create_action.data_contract_ref();
            let Some(fee_shares) = contract.config().fee_shares() else {
                return Ok(action);
            };
            // The owner signed this transition, so it exists; everybody else is looked up.
            let owner_id = contract.owner_id();
            let allocated: Vec<Identifier> = fee_shares
                .allocations()
                .iter()
                .map(|allocation| allocation.identity)
                .filter(|identity_id| *identity_id != owner_id)
                .collect();
            (contract.id(), allocated)
        };

        for identity_id in &allocated {
            if !validate_identity_exists(
                platform.drive,
                identity_id,
                execution_context,
                tx,
                platform_version,
            )? {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    StateTransitionAction::BumpIdentityNonceAction(
                        BumpIdentityNonceAction::from_borrowed_data_contract_create_transition(
                            self,
                        ),
                    ),
                    vec![
                        ContractFeeShareIdentityNotFoundError::new(contract_id, *identity_id)
                            .into(),
                    ],
                ));
            }
        }

        Ok(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::types::execution_operation::ValidationOperation;
    use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContextMethodsV0;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::prelude::IdentityNonce;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use drive::state_transition_action::system::bump_identity_nonce_action::BumpIdentityNonceActionAccessorsV0;
    use platform_version::version::mocks::v10_test::TEST_PLATFORM_V10;
    use platform_version::DefaultForPlatformVersion;

    fn fixture_contract(platform_version: &PlatformVersion) -> DataContract {
        get_data_contract_fixture(
            None,
            IdentityNonce::default(),
            platform_version.protocol_version,
        )
        .data_contract_owned()
    }

    /// The fixture contract allocating its fee shares to `identities`, one share each.
    fn contract_allocating_to(
        identities: &[Identifier],
        platform_version: &PlatformVersion,
    ) -> DataContract {
        let mut contract = fixture_contract(platform_version);
        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: identities.len() as u32,
            locked_until: None,
            allocations: identities
                .iter()
                .map(|identity| ContractFeeShareAllocation {
                    identity: *identity,
                    shares: 1,
                    release: None,
                })
                .collect(),
        });
        contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
        contract
    }

    fn create_transition(
        data_contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> DataContractCreateTransition {
        DataContractCreateTransitionV0 {
            data_contract:
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    data_contract,
                    platform_version,
                )
                .expect("failed to convert data contract"),
            identity_nonce: IdentityNonce::default(),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into()
    }

    /// Validates the transition's state as a block does, on a fresh platform, by generation 3
    /// or by generation 2, and returns the result with the operations it billed.
    fn validate_state(
        transition: &DataContractCreateTransition,
        generation_3: bool,
        platform_version: &PlatformVersion,
    ) -> (
        ConsensusValidationResult<StateTransitionAction>,
        Vec<ValidationOperation>,
    ) {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        let state = platform.state.load_full();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("failed to create execution context");
        let result = if generation_3 {
            transition.validate_state_v3::<MockCoreRPCLike>(
                &platform_ref,
                &BlockInfo::default(),
                ValidationMode::Validator,
                None,
                &mut execution_context,
                platform_version,
            )
        } else {
            transition.validate_state_v2::<MockCoreRPCLike>(
                &platform_ref,
                &BlockInfo::default(),
                ValidationMode::Validator,
                None,
                &mut execution_context,
                platform_version,
            )
        }
        .expect("failed to validate state");
        (result, execution_context.operations_consume())
    }

    fn identity_lookups(operations: &[ValidationOperation]) -> usize {
        operations
            .iter()
            .filter(|operation| matches!(operation, ValidationOperation::RetrieveIdentity(_)))
            .count()
    }

    /// A contract declaring no fee shares is judged by generation 3 as by generation 2, the one
    /// protocol version 15 runs: the same result and the same billed operations, no read added.
    #[test]
    fn should_judge_a_contract_declaring_no_fee_shares_as_generation_2_does() {
        for platform_version in [PlatformVersion::latest(), &TEST_PLATFORM_V10] {
            let data_contract = fixture_contract(platform_version);
            let transition = create_transition(&data_contract, platform_version);

            let (result_2, operations_2) = validate_state(&transition, false, platform_version);
            let (result_3, operations_3) = validate_state(&transition, true, platform_version);

            assert_matches!(result_3.errors.as_slice(), [], "{:?}", result_3.errors);
            assert_eq!(result_3.errors, result_2.errors);
            assert_matches!(
                (&result_2.data, &result_3.data),
                (
                    Some(StateTransitionAction::DataContractCreateAction(before)),
                    Some(StateTransitionAction::DataContractCreateAction(after))
                ) if before.data_contract_ref() == after.data_contract_ref()
            );
            assert_eq!(operations_3, operations_2);
        }
    }

    /// The owner signed the transition, so it is not looked up; everybody else is, in the order
    /// declared, each lookup billed, up to the first that does not exist.
    #[test]
    fn should_bill_a_lookup_for_each_allocated_identity_up_to_the_first_missing_one() {
        let platform_version = &TEST_PLATFORM_V10;
        let owner_id = fixture_contract(platform_version).owner_id();
        let first_missing = Identifier::from([0x51; 32]);
        let second_missing = Identifier::from([0x52; 32]);

        // The owner alone: valid, with no lookup beyond what generation 2 bills.
        let mut owner_only = contract_allocating_to(&[owner_id], platform_version);
        owner_only.set_owner_id(owner_id);
        let transition = create_transition(&owner_only, platform_version);
        let (result_2, operations_2) = validate_state(&transition, false, platform_version);
        let (result_3, operations_3) = validate_state(&transition, true, platform_version);
        assert_matches!(result_2.errors.as_slice(), [], "{:?}", result_2.errors);
        assert_matches!(result_3.errors.as_slice(), [], "{:?}", result_3.errors);
        assert_eq!(operations_3, operations_2);

        // The owner and two identities that do not exist: refused for the first, after one
        // more lookup than generation 2 bills, with the owner's nonce bumped.
        let mut contract =
            contract_allocating_to(&[owner_id, first_missing, second_missing], platform_version);
        contract.set_owner_id(owner_id);
        let contract_id = contract.id();
        let transition = create_transition(&contract, platform_version);
        let (_, operations_2) = validate_state(&transition, false, platform_version);
        let (result_3, operations_3) = validate_state(&transition, true, platform_version);

        assert_matches!(
            result_3.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::ContractFeeShareIdentityNotFoundError(error)
            )] if error.contract_id() == contract_id && error.identity_id() == first_missing,
            "{:?}",
            result_3.errors
        );
        assert_matches!(
            result_3.data,
            Some(StateTransitionAction::BumpIdentityNonceAction(action))
                if action.identity_id() == owner_id && action.identity_nonce() == 0
        );
        assert_eq!(
            identity_lookups(&operations_3),
            identity_lookups(&operations_2) + 1
        );
        assert_eq!(operations_3.len(), operations_2.len() + 1);
    }
}
