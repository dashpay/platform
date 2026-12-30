use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::contract_moderation::ContractFeeShareIdentityNotFoundError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::execution::validation::state_transition::state_transitions::data_contract_update::state::v1::DataContractUpdateStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

pub(in crate::execution::validation::state_transition::state_transitions::data_contract_update) trait DataContractUpdateStateTransitionStateValidationV2
{
    fn validate_state_v2<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DataContractUpdateStateTransitionStateValidationV2 for DataContractUpdateTransition {
    /// v1, then, for the update that adds fee shares (`config.feeShares`) to a contract that
    /// declared none, every identity the declaration allocates shares to must exist: that
    /// update is the one that stores the holdings, and a payout to an identity that does not
    /// exist is a write Drive cannot apply. Each lookup is billed; a miss is paid and bumps
    /// the identity contract nonce, like the other refusals of the state.
    ///
    /// An update of a contract that already declared fee shares looks nobody up: the
    /// declaration cannot change (`DataContractConfig::validate_update` 3, which v0 runs), its
    /// identities were looked up when it was added, and identities are never removed. An
    /// update declaring no fee shares is judged as by v1, with no read added. No protocol
    /// version admits a contract that declares fee shares yet.
    fn validate_state_v2<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let action = self.validate_state_v1(
            platform,
            block_info,
            validation_mode,
            execution_context,
            tx,
            platform_version,
        )?;

        if !action.is_valid() {
            return Ok(action);
        }

        let StateTransitionAction::DataContractUpdateAction(update_action) =
            action.data_as_borrowed()?
        else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a valid data contract update state validation must contain an update action",
            )));
        };
        let contract = update_action.data_contract_ref();
        let contract_id = contract.id();

        let allocated = identities_allocated_fee_shares_by_the_update(
            contract,
            platform,
            block_info,
            execution_context,
            tx,
            platform_version,
        )?;
        for identity_id in &allocated {
            if !validate_identity_exists(
                platform.drive,
                identity_id,
                execution_context,
                tx,
                platform_version,
            )? {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    StateTransitionAction::BumpIdentityDataContractNonceAction(
                        BumpIdentityDataContractNonceAction::from_borrowed_data_contract_update_transition(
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

/// The identities `contract` allocates fee shares to when the stored contract declares none,
/// the owner left out (it signed this transition, so it exists); nobody when `contract`
/// declares none, or when the stored contract already declares fee shares. The stored contract
/// is only read for a contract that declares fee shares, and the read is billed like every
/// other read here, from the fee the fetch returns (never from the fee a cached fetch info
/// carries, which depends on the node's cache), whether it was served from the cache or from
/// disk.
fn identities_allocated_fee_shares_by_the_update<C: CoreRPCLike>(
    contract: &DataContract,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Vec<Identifier>, Error> {
    let Some(fee_shares) = contract.config().fee_shares() else {
        return Ok(vec![]);
    };

    let (fee, stored) = platform.drive.get_contract_with_fetch_info_and_fee(
        contract.id().to_buffer(),
        Some(&block_info.epoch),
        false,
        tx,
        platform_version,
    )?;
    if let Some(fee) = fee {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    }
    let already_declared = stored
        .as_ref()
        .is_some_and(|stored| stored.contract.config().fee_shares().is_some());
    if already_declared {
        return Ok(vec![]);
    }

    let owner_id = contract.owner_id();
    Ok(fee_shares
        .allocations()
        .iter()
        .map(|allocation| allocation.identity)
        .filter(|identity_id| *identity_id != owner_id)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::prelude::IdentityNonce;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransitionV0;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::tests::json_document::written_for_protocol_version;
    use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceActionAccessorsV0;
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

    /// Fee shares allocated to `identities`, one share each.
    fn allocating_to(identities: &[Identifier]) -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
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
        })
    }

    /// Stores `stored` on a fresh platform and validates, as a block does, the state of the
    /// update of it to its next version declaring `fee_shares`, by generation 2 or by
    /// generation 1. Returns the result with the operations it billed.
    fn validate_update(
        stored: &DataContract,
        fee_shares: Option<ContractFeeShares>,
        generation_2: bool,
        platform_version: &PlatformVersion,
    ) -> (
        ConsensusValidationResult<StateTransitionAction>,
        Vec<ValidationOperation>,
    ) {
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();
        platform
            .drive
            .apply_contract(
                stored,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("failed to apply contract");

        let mut updated = stored.clone();
        updated.set_version(stored.version() + 1);
        updated.set_config(updated.config().clone().with_fee_shares(fee_shares));
        // From protocol version 16 an update names the type each integer property is stored as
        let updated = written_for_protocol_version(updated, platform_version)
            .expect("expected the contract to name its integer types");
        let transition: DataContractUpdateTransition = DataContractUpdateTransitionV0 {
            identity_contract_nonce: IdentityNonce::default(),
            data_contract:
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &updated,
                    platform_version,
                )
                .expect("failed to convert data contract"),
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();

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
        let result = if generation_2 {
            transition.validate_state_v2::<MockCoreRPCLike>(
                &platform_ref,
                &BlockInfo::default(),
                ValidationMode::Validator,
                &mut execution_context,
                None,
                platform_version,
            )
        } else {
            transition.validate_state_v1::<MockCoreRPCLike>(
                &platform_ref,
                &BlockInfo::default(),
                ValidationMode::Validator,
                &mut execution_context,
                None,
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

    /// An update declaring no fee shares is judged by generation 2 as by generation 1, the one
    /// protocol versions 14 and 15 run: the same result and the same billed operations, no read
    /// added.
    #[test]
    fn should_judge_an_update_declaring_no_fee_shares_as_generation_1_does() {
        for platform_version in [PlatformVersion::latest(), &TEST_PLATFORM_V10] {
            let stored = fixture_contract(platform_version);

            let (result_1, operations_1) = validate_update(&stored, None, false, platform_version);
            let (result_2, operations_2) = validate_update(&stored, None, true, platform_version);

            assert_matches!(result_2.errors.as_slice(), [], "{:?}", result_2.errors);
            assert_eq!(result_2.errors, result_1.errors);
            assert_matches!(
                (&result_1.data, &result_2.data),
                (
                    Some(StateTransitionAction::DataContractUpdateAction(before)),
                    Some(StateTransitionAction::DataContractUpdateAction(after))
                ) if before.data_contract_ref() == after.data_contract_ref()
            );
            assert_eq!(operations_2, operations_1);
        }
    }

    /// The update that adds fee shares reads the stored contract once, billed, and looks up
    /// every allocated identity but the owner up to the first that does not exist.
    #[test]
    fn should_look_up_the_identities_of_the_fee_shares_an_update_adds() {
        let platform_version = &TEST_PLATFORM_V10;
        let stored = fixture_contract(platform_version);
        let owner_id = stored.owner_id();
        let first_missing = Identifier::from([0x51; 32]);
        let second_missing = Identifier::from([0x52; 32]);

        // The owner alone: valid, with the read of the stored contract and no lookup added.
        let owner_only = Some(allocating_to(&[owner_id]));
        let (result_1, operations_1) =
            validate_update(&stored, owner_only.clone(), false, platform_version);
        let (result_2, operations_2) = validate_update(&stored, owner_only, true, platform_version);
        assert_matches!(result_1.errors.as_slice(), [], "{:?}", result_1.errors);
        assert_matches!(result_2.errors.as_slice(), [], "{:?}", result_2.errors);
        assert_eq!(
            identity_lookups(&operations_2),
            identity_lookups(&operations_1)
        );
        assert_eq!(operations_2.len(), operations_1.len() + 1);
        assert_matches!(
            operations_2.last(),
            Some(ValidationOperation::PrecalculatedOperation(_))
        );

        // Two identities that do not exist: refused for the first, after one lookup, with the
        // owner's contract nonce bumped.
        let added = Some(allocating_to(&[owner_id, first_missing, second_missing]));
        let (_, operations_1) = validate_update(&stored, added.clone(), false, platform_version);
        let (result_2, operations_2) = validate_update(&stored, added, true, platform_version);
        assert_matches!(
            result_2.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::ContractFeeShareIdentityNotFoundError(error)
            )] if error.contract_id() == stored.id() && error.identity_id() == first_missing,
            "{:?}",
            result_2.errors
        );
        assert_matches!(
            result_2.data,
            Some(StateTransitionAction::BumpIdentityDataContractNonceAction(action))
                if action.identity_id() == owner_id && action.data_contract_id() == stored.id()
        );
        assert_eq!(
            identity_lookups(&operations_2),
            identity_lookups(&operations_1) + 1
        );
    }

    /// A contract that already declares fee shares is not read for them again and nobody is
    /// looked up: the declaration cannot change, and its identities were looked up when it was
    /// added.
    #[test]
    fn should_look_nobody_up_for_an_update_keeping_the_fee_shares() {
        let platform_version = &TEST_PLATFORM_V10;
        let mut stored = fixture_contract(platform_version);
        // A holder that never was an identity: a lookup would refuse the update.
        let fee_shares = allocating_to(&[stored.owner_id(), Identifier::from([0x51; 32])]);
        stored.set_config(
            stored
                .config()
                .clone()
                .with_fee_shares(Some(fee_shares.clone())),
        );

        let (result_1, operations_1) =
            validate_update(&stored, Some(fee_shares.clone()), false, platform_version);
        let (result_2, operations_2) =
            validate_update(&stored, Some(fee_shares), true, platform_version);

        assert_matches!(result_1.errors.as_slice(), [], "{:?}", result_1.errors);
        assert_matches!(result_2.errors.as_slice(), [], "{:?}", result_2.errors);
        assert_eq!(
            identity_lookups(&operations_2),
            identity_lookups(&operations_1)
        );
        // The one read of the stored contract, which says the declaration is not new.
        assert_eq!(operations_2.len(), operations_1.len() + 1);
    }
}
