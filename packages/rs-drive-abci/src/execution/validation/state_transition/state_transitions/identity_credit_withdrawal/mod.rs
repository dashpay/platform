#[cfg(test)]
mod destination_tests;
mod nonce;
pub(crate) mod signature_purpose_matches_requirements;
mod structure;
mod transform_into_action;

use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

use drive::grovedb::TransactionArg;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;

use crate::execution::validation::state_transition::identity_credit_withdrawal::transform_into_action::v0::IdentityCreditWithdrawalStateTransitionStateValidationV0;
use crate::execution::validation::state_transition::identity_credit_withdrawal::transform_into_action::v1::IdentityCreditWithdrawalStateTransitionStateValidationV1;
use crate::execution::validation::state_transition::identity_credit_withdrawal::transform_into_action::v2::IdentityCreditWithdrawalStateTransitionStateValidationV2;
use crate::execution::validation::state_transition::identity_credit_withdrawal::structure::v0::IdentityCreditWithdrawalStateTransitionStructureValidationV0;
use crate::execution::validation::state_transition::identity_credit_withdrawal::structure::v1::IdentityCreditWithdrawalStateTransitionStructureValidationV1;
use crate::execution::validation::state_transition::identity_credit_withdrawal::structure::v2::IdentityCreditWithdrawalStateTransitionStructureValidationV2;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::transformer::StateTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform_state::PlatformStateV0Methods;

impl StateTransitionActionTransformer for IdentityCreditWithdrawalTransition {
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        _remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        _validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let platform_version = platform.state.current_platform_version()?;

        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_credit_withdrawal_state_transition
            .transform_into_action
        {
            0 => self.transform_into_action_v0(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            1 => self.transform_into_action_v1(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            2 => self.transform_into_action_v2(
                platform,
                block_info,
                execution_context,
                tx,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity credit withdrawal transition: transform_into_action".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}

impl StateTransitionBasicStructureValidationV0 for IdentityCreditWithdrawalTransition {
    fn validate_basic_structure(
        &self,
        _network_type: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .identity_credit_withdrawal_state_transition
            .basic_structure
        {
            Some(0) => {
                // Returns not supported
                self.validate_basic_structure_v0(platform_version)
            }
            Some(1) => self.validate_basic_structure_v1(platform_version),
            Some(2) => self.validate_basic_structure_v2(platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "identity credit withdrawal transition: validate_basic_structure"
                    .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "identity credit withdrawal transition: validate_basic_structure"
                    .to_string(),
                known_versions: vec![0, 1, 2],
            })),
        }
    }
}

#[cfg(test)]
pub(in crate::execution::validation::state_transition) mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::execution::validation::state_transition::tests::{
        setup_identity_with_withdrawal_key_and_system_credits, setup_masternode_owner_identity,
        setup_masternode_owner_identity_with_transfer_key,
    };
    use crate::platform_types::masternode::payout_address::MasternodePayout;
    use crate::platform_types::platform::Platform as Node;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use assert_matches::assert_matches;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::document::DocumentV0Getters;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::core_script::CoreScript;
    use dpp::identity::KeyType::{ECDSA_HASH160, ECDSA_SECP256K1};
    use dpp::identity::{convert_credits_to_duffs, IdentityPublicKey};
    use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
        IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
    };
    use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
    use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
    use dpp::state_transition::{GetDataContractSecurityLevelRequirementFn, StateTransition};
    use dpp::withdrawal::Pooling;
    use dpp::withdrawal::{asset_unlock_core_fee_duffs, min_withdrawal_amount_with_core_fee};
    use drive::grovedb::Transaction;
    use platform_version::version::v1::PROTOCOL_VERSION_1;
    use platform_version::version::PlatformVersion;
    use rand::prelude::StdRng;
    use rand::{Rng, SeedableRng};
    use simple_signer::signer::SimpleSigner;

    #[tokio::test]
    async fn test_identity_credit_withdrawal_is_disabled_on_release() {
        let platform_version = PlatformVersion::first();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut rng = StdRng::seed_from_u64(567);

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(PROTOCOL_VERSION_1)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

        let (identity, signer, _, withdrawal_key) =
            setup_identity_with_withdrawal_key_and_system_credits(
                &mut platform,
                rng.gen(),
                ECDSA_SECP256K1,
                dash_to_credits!(0.5),
            );

        let platform_state = platform.state.load();

        let withdrawal_amount = dash_to_credits!(0.1);

        let credit_withdrawal_transition = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            Some(CoreScript::random_p2pkh(&mut rng)),
            withdrawal_amount,
            Pooling::Never,
            1,
            0,
            signer,
            Some(&withdrawal_key),
            PreferredKeyPurposeForSigningWithdrawal::Any,
            2,
            platform_version,
            Some(1),
        )
        .await
        .expect("expected a credit withdrawal transition");

        let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![credit_withdrawal_transition_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_))
            )]
        );
    }

    #[tokio::test]
    async fn test_identity_credit_withdrawal_with_withdrawal_address_creates_withdrawal_document() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut rng = StdRng::seed_from_u64(567);

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

        let (identity, signer, _, withdrawal_key) =
            setup_identity_with_withdrawal_key_and_system_credits(
                &mut platform,
                rng.gen(),
                ECDSA_SECP256K1,
                dash_to_credits!(0.5),
            );

        let platform_state = platform.state.load();

        let withdrawal_amount = dash_to_credits!(0.1);

        let credit_withdrawal_transition = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            Some(CoreScript::random_p2pkh(&mut rng)),
            withdrawal_amount,
            Pooling::Never,
            1,
            0,
            signer,
            Some(&withdrawal_key),
            PreferredKeyPurposeForSigningWithdrawal::Any,
            2,
            platform_version,
            None,
        )
        .await
        .expect("expected a credit withdrawal transition");

        let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        // CheckTx root-invariance guard (devnet paloma h788): `check_tx` asserts under
        // cfg(test) that it never mutates committed grovedb state, so running the canonical
        // valid fixture through it pins the invariant for this transition type.
        crate::test::helpers::state_mutation_guard::assert_check_tx_valid_at_all_levels(
            &platform,
            &credit_withdrawal_transition_serialized_transition,
            "identity credit withdrawal",
        );

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![credit_withdrawal_transition_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default_with_time(1_200_001_000),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }

    #[tokio::test]
    async fn test_identity_credit_withdrawal_without_withdrawal_address_creates_withdrawal_document_when_signing_with_withdrawal_key(
    ) {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut rng = StdRng::seed_from_u64(567);

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

        let (identity, signer, _, withdrawal_key) =
            setup_identity_with_withdrawal_key_and_system_credits(
                &mut platform,
                rng.gen(),
                ECDSA_HASH160,
                dash_to_credits!(0.5),
            );

        let platform_state = platform.state.load();

        let withdrawal_amount = dash_to_credits!(0.1);

        let credit_withdrawal_transition = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            None,
            withdrawal_amount,
            Pooling::Never,
            1,
            0,
            signer,
            Some(&withdrawal_key),
            PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
            2,
            platform_version,
            None,
        )
        .await
        .expect("expected a credit withdrawal transition");

        let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![credit_withdrawal_transition_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default_with_time(1_200_001_000),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }

    #[tokio::test]
    async fn test_masternode_credit_withdrawal_without_withdrawal_address_creates_withdrawal_document_when_signing_with_withdrawal_key(
    ) {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut rng = StdRng::seed_from_u64(529);

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

        let (identity, signer, _, _) = setup_masternode_owner_identity(
            &mut platform,
            rng.gen(),
            dash_to_credits!(0.5),
            platform_version,
        );

        let platform_state = platform.state.load();

        let withdrawal_amount = dash_to_credits!(0.1);

        let credit_withdrawal_transition = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            None,
            withdrawal_amount,
            Pooling::Never,
            1,
            0,
            signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
            2,
            platform_version,
            None,
        )
        .await
        .expect("expected a credit withdrawal transition");

        let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![credit_withdrawal_transition_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default_with_time(1_200_001_000),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }

    #[tokio::test]
    async fn test_masternode_credit_withdrawal_without_withdrawal_address_creates_withdrawal_document_when_signing_with_owner_key(
    ) {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut rng = StdRng::seed_from_u64(529);

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

        let (identity, signer, _, _) = setup_masternode_owner_identity(
            &mut platform,
            rng.gen(),
            dash_to_credits!(0.5),
            platform_version,
        );

        let platform_state = platform.state.load();

        let withdrawal_amount = dash_to_credits!(0.1);

        let credit_withdrawal_transition = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            None,
            withdrawal_amount,
            Pooling::Never,
            1,
            0,
            signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::OwnerOnly,
            2,
            platform_version,
            None,
        )
        .await
        .expect("expected a credit withdrawal transition");

        let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![credit_withdrawal_transition_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default_with_time(1_200_001_000),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
    }

    const SCRIPT_HASH: [u8; 20] = [0xa1; 20];

    /// Build the same unsigned owner withdrawal for legacy and split authorization.
    pub(in crate::execution::validation::state_transition) fn script_owner_withdrawal(
        platform: &mut TempPlatform<MockCoreRPCLike>,
        amount: u64,
        version: &PlatformVersion,
    ) -> (StateTransition, SimpleSigner, IdentityPublicKey) {
        let mut rpc = MockCoreRPCLike::new();
        rpc.expect_get_credit_pool_balance()
            .returning(|_| Ok(5_000_000_000_000));
        rpc.expect_get_coinbase_payload_version()
            .returning(|_| Ok(Some(3)));
        platform.core_rpc = rpc;
        let key = Node::<MockCoreRPCLike>::get_owner_identity_withdrawal_key(
            MasternodePayout::P2sh(SCRIPT_HASH),
            0,
            version,
        )
        .unwrap();
        let (identity, signer, owner, _) = setup_masternode_owner_identity_with_transfer_key(
            platform,
            529,
            dash_to_credits!(1),
            Some(key),
            version,
        );
        let st = StateTransition::from(IdentityCreditWithdrawalTransitionV1 {
            identity_id: identity.id(),
            amount,
            core_fee_per_byte: 1,
            pooling: Pooling::Never,
            output_script: None,
            nonce: 1,
            ..Default::default()
        });
        (st, signer, owner)
    }

    /// Check both the queued document and the actual output sent for signing.
    pub(in crate::execution::validation::state_transition) fn assert_script_asset_unlock(
        platform: &TempPlatform<MockCoreRPCLike>,
        amount: u64,
        tx: &Transaction,
        version: &PlatformVersion,
    ) {
        let state = platform.state.load();
        let block = BlockInfo {
            height: 902,
            core_height: 10_000,
            // the first block of the next 6 seconds, which pools withdrawals
            ..BlockInfo::default_with_time(1_200_006_000)
        };
        let docs = platform
            .drive
            .fetch_oldest_withdrawal_documents(Some(tx), version)
            .unwrap();
        let expected = CoreScript::new_p2sh(SCRIPT_HASH).to_bytes();
        let scripts: Vec<_> = docs
            .values()
            .flatten()
            .map(|doc| doc.properties().get_bytes("outputScript").unwrap())
            .collect();
        assert_eq!(scripts, vec![expected.clone()]);
        platform
            .drive
            .record_credit_inflow(dash_to_credits!(100), &block, Some(tx), version)
            .unwrap();
        platform
            .pool_withdrawals_into_transactions_queue(&block, &state, &state, Some(tx), version)
            .unwrap();
        let unlocks = platform
            .dequeue_and_build_unsigned_withdrawal_transactions(
                [1; 32],
                &block,
                &state,
                Some(tx),
                version,
            )
            .unwrap();
        assert_eq!(unlocks.len(), 1);
        let outputs = &unlocks.first().unwrap().output;
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].script_pubkey.as_bytes(), expected);
        assert_eq!(
            outputs[0].value,
            convert_credits_to_duffs(amount).unwrap()
                - asset_unlock_core_fee_duffs(1, version).unwrap()
        );
        assert!(outputs[0].value > outputs[0].script_pubkey.dust_value().to_sat());
    }

    async fn script_withdrawal(amount: u64, invalid_signer: bool) {
        let version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false);
        let (mut st, signer, owner) = script_owner_withdrawal(&mut platform, amount, version);
        st.sign_external(
            &owner,
            &signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await
        .unwrap();
        if invalid_signer {
            st.set_signature_public_key_id(0);
        }
        let state = platform.state.load();
        let tx = platform.drive.grove.start_transaction();
        let block = BlockInfo {
            height: 901,
            core_height: 10_000,
            ..BlockInfo::default_with_time(1_200_001_000)
        };
        let result = platform
            .platform
            .process_raw_state_transitions(
                &vec![st.serialize_to_bytes().unwrap()],
                &state,
                &block,
                &tx,
                version,
                false,
                None,
            )
            .unwrap();
        if invalid_signer {
            assert_matches!(
                result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(
                        SignatureError::InvalidIdentityPublicKeyTypeError(_)
                    )
                )]
            );
            return;
        }
        assert_matches!(
            result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        assert_script_asset_unlock(&platform, amount, &tx, version);
    }

    #[tokio::test]
    async fn should_pay_a_script_when_a_masternode_owner_paid_to_a_script_withdraws_with_the_owner_key(
    ) {
        script_withdrawal(dash_to_credits!(0.1), false).await;
    }

    #[tokio::test]
    async fn should_build_an_asset_unlock_paying_the_script() {
        script_withdrawal(
            min_withdrawal_amount_with_core_fee(1, PlatformVersion::latest()),
            false,
        )
        .await;
    }

    #[tokio::test]
    async fn should_refuse_a_withdrawal_signed_with_a_script_hash_key() {
        script_withdrawal(dash_to_credits!(0.1), true).await;
    }

    mod errors {
        use super::*;
        use dpp::consensus::state::state_error::StateError;

        #[tokio::test]
        async fn test_credit_withdrawal_without_withdrawal_address_with_a_non_payable_transfer_key()
        {
            for (version, paid) in [
                (PlatformVersion::get(15).unwrap(), false),
                (PlatformVersion::latest(), true),
            ] {
                non_payable_transfer_key(version, paid).await;
            }
        }

        async fn non_payable_transfer_key(platform_version: &PlatformVersion, paid: bool) {
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut rng = StdRng::seed_from_u64(567);

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

            let (identity, signer, _, withdrawal_key) =
                setup_identity_with_withdrawal_key_and_system_credits(
                    &mut platform,
                    rng.gen(),
                    ECDSA_SECP256K1,
                    dash_to_credits!(0.5),
                );

            let platform_state = platform.state.load();

            let withdrawal_amount = dash_to_credits!(0.1);

            let credit_withdrawal_transition =
                IdentityCreditWithdrawalTransition::try_from_identity(
                    &identity,
                    None,
                    withdrawal_amount,
                    Pooling::Never,
                    1,
                    0,
                    signer,
                    Some(&withdrawal_key),
                    PreferredKeyPurposeForSigningWithdrawal::TransferOnly,
                    2,
                    platform_version,
                    None,
                )
                .await
                .expect("expected a credit withdrawal transition");

            let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![credit_withdrawal_transition_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default_with_time(1_200_001_000),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            let error = match processing_result.execution_results().as_slice() {
                [StateTransitionExecutionResult::PaidConsensusError { error, .. }] if paid => error,
                [StateTransitionExecutionResult::UnpaidConsensusError(error)] if !paid => error,
                other => panic!("unexpected refusal {other:?}"),
            };
            assert_matches!(
                error,
                ConsensusError::StateError(
                    StateError::NoTransferKeyForCoreWithdrawalAvailableError(_)
                )
            );
        }

        #[tokio::test]
        async fn should_refuse_a_raw_owner_signed_withdrawal_with_an_output_script() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut rng = StdRng::seed_from_u64(529);

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

            let (identity, signer, owner_key, _) = setup_masternode_owner_identity(
                &mut platform,
                rng.gen(),
                dash_to_credits!(0.5),
                platform_version,
            );

            let platform_state = platform.state.load();

            // Build the raw transition so this test exercises the node's refusal.
            let mut credit_withdrawal_transition =
                StateTransition::from(IdentityCreditWithdrawalTransitionV1 {
                    identity_id: identity.id(),
                    amount: dash_to_credits!(0.1),
                    core_fee_per_byte: 1,
                    pooling: Pooling::Never,
                    output_script: Some(CoreScript::random_p2pkh(&mut rng)),
                    nonce: 2,
                    ..Default::default()
                });
            credit_withdrawal_transition
                .sign_external(
                    &owner_key,
                    &signer,
                    None::<GetDataContractSecurityLevelRequirementFn>,
                )
                .await
                .expect("expected a signed credit withdrawal transition");

            let credit_withdrawal_transition_serialized_transition = credit_withdrawal_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![credit_withdrawal_transition_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default_with_time(1_200_001_000),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(
                        BasicError::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError(_)
                    )
                )]
            );
        }
    }

    /// A withdrawal that reserves more than the floor of the Core-anchored limit (1500 Dash)
    /// is accepted only while Platform holds 50,000 Dash of credits (protocol version 16).
    mod large_withdrawal_total_credits {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::raise_total_credits_to_large_withdrawal_minimum;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use crate::test::helpers::state_mutation_guard::{
            assert_check_tx_valid_at_all_levels, check_tx_at_all_levels,
        };
        use dpp::consensus::state::state_error::StateError;
        use dpp::fee::Credits;

        /// A platform with an identity holding 2000 Dash, and that identity's signed
        /// withdrawal of `amount`.
        async fn platform_and_withdrawal_of(
            amount: Credits,
        ) -> (TempPlatform<MockCoreRPCLike>, Vec<u8>) {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut rng = StdRng::seed_from_u64(567);

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false); //next epoch

            let (identity, signer, _, withdrawal_key) =
                setup_identity_with_withdrawal_key_and_system_credits(
                    &mut platform,
                    rng.gen(),
                    ECDSA_SECP256K1,
                    dash_to_credits!(2000),
                );

            let withdrawal = IdentityCreditWithdrawalTransition::try_from_identity(
                &identity,
                Some(CoreScript::random_p2pkh(&mut rng)),
                amount,
                Pooling::Never,
                1,
                0,
                signer,
                Some(&withdrawal_key),
                PreferredKeyPurposeForSigningWithdrawal::Any,
                2,
                platform_version,
                None,
            )
            .await
            .expect("expected a credit withdrawal transition")
            .serialize_to_bytes()
            .expect("expected a serialized state transition");

            (platform, withdrawal)
        }

        /// What a block does with `withdrawal`; the block is not committed.
        fn execute_in_a_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            withdrawal: &[u8],
        ) -> Vec<StateTransitionExecutionResult> {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            platform
                .platform
                .process_raw_state_transitions(
                    &vec![withdrawal.to_vec()],
                    &platform_state,
                    &BlockInfo::default_with_time(1_200_001_000),
                    &transaction,
                    PlatformVersion::latest(),
                    false,
                    None,
                )
                .expect("expected to process state transition")
                .execution_results()
                .to_vec()
        }

        #[tokio::test]
        async fn should_refuse_without_a_fee_a_withdrawal_above_1500_dash_until_platform_holds_50000_dash(
        ) {
            let amount = dash_to_credits!(1500) + 1;
            let (platform, withdrawal) = platform_and_withdrawal_of(amount).await;

            // One credit short of 50,000 Dash.
            raise_total_credits_to_large_withdrawal_minimum(&platform, 1);

            // Check tx refuses it on arrival, and on a recheck evicts one admitted earlier.
            for (level, result) in check_tx_at_all_levels(&platform, &withdrawal) {
                let result = result.expect("expected check tx to run");
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::LargeWithdrawalTotalCreditsTooLowError(error)
                    )] if error.amount() == amount
                        && error.largest_unconditional_amount() == dash_to_credits!(1500)
                        && error.total_credits() == dash_to_credits!(50000) - 1
                        && error.min_total_credits() == dash_to_credits!(50000),
                    "check tx {level:?}"
                );
            }

            // A block refuses it without a fee.
            assert_matches!(
                execute_in_a_block(&platform, &withdrawal).as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::LargeWithdrawalTotalCreditsTooLowError(
                        _
                    ))
                )]
            );

            // At 50,000 Dash the same withdrawal is accepted.
            raise_total_credits_to_large_withdrawal_minimum(&platform, 0);

            assert_check_tx_valid_at_all_levels(
                &platform,
                &withdrawal,
                "a withdrawal above 1500 Dash from a platform holding 50,000 Dash",
            );
            assert_matches!(
                execute_in_a_block(&platform, &withdrawal).as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn should_accept_a_withdrawal_of_1500_dash_whatever_platform_holds() {
            let (platform, withdrawal) = platform_and_withdrawal_of(dash_to_credits!(1500)).await;

            assert_check_tx_valid_at_all_levels(
                &platform,
                &withdrawal,
                "a withdrawal of 1500 Dash from a platform holding 2000 Dash",
            );
            assert_matches!(
                execute_in_a_block(&platform, &withdrawal).as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
    }
}
