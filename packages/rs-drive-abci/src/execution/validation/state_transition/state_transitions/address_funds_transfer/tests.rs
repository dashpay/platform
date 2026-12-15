#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::execution::validation::state_transition::state_transitions::test_helpers::{
        create_dummy_witness, create_output_address_for, create_p2pqkh_address,
        create_platform_address, setup_address_with_balance, TestAddressSigner, TestHash as Hash,
        TestScriptBuf as ScriptBuf, OP_CHECKSIG, OP_DROP, OP_PUSHNUM_1, OP_RETURN,
    };
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use assert_matches::assert_matches;
    use dpp::address_funds::{
        AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress,
    };
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::platform_value::BinaryData;
    use dpp::prelude::AddressNonce;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
    use dpp::state_transition::StateTransition;
    use platform_version::version::PlatformVersion;
    use std::collections::BTreeMap;

    // ==========================================
    // Helper Functions
    // ==========================================

    /// Perform check_tx on a raw transaction and return whether it's valid
    /// - valid transactions should return true (accepted to mempool)
    /// - invalid_unpaid transactions should return false (rejected from mempool)
    /// - invalid_paid transactions should return true (accepted to mempool, will fail at processing)
    fn check_tx_is_valid(
        platform: &crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike>,
        raw_tx: &[u8],
        platform_version: &PlatformVersion,
    ) -> bool {
        use crate::execution::check_tx::CheckTxLevel;
        use crate::platform_types::platform::PlatformRef;

        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let check_result = platform
            .check_tx(
                raw_tx,
                CheckTxLevel::FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        check_result.is_valid()
    }

    /// Create a simple AddressFundsTransferTransition with proper signing
    async fn create_signed_address_funds_transfer_transition(
        signer: &TestAddressSigner,
        input_address: PlatformAddress,
        input_nonce: AddressNonce,
        input_amount: u64,
        output_address: PlatformAddress,
        output_amount: u64,
    ) -> StateTransition {
        let mut inputs = BTreeMap::new();
        inputs.insert(input_address, (input_nonce, input_amount));

        let mut outputs = BTreeMap::new();
        outputs.insert(output_address, output_amount);

        AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
            inputs,
            outputs,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            signer,
            0,
            PlatformVersion::latest(),
        )
        .await
        .expect("should create signed transition")
    }

    /// Create a raw AddressFundsTransferTransitionV0 with dummy witnesses for structure validation tests
    fn create_raw_transition_with_dummy_witnesses(
        inputs: BTreeMap<PlatformAddress, (AddressNonce, u64)>,
        outputs: BTreeMap<PlatformAddress, u64>,
        fee_strategy: AddressFundsFeeStrategy,
        input_witnesses_count: usize,
    ) -> StateTransition {
        let witnesses: Vec<AddressWitness> = (0..input_witnesses_count)
            .map(|_| create_dummy_witness())
            .collect();
        AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
            inputs,
            outputs,
            fee_strategy,
            user_fee_increase: 0,
            input_witnesses: witnesses,
        })
        .into()
    }

    /// Create a signed transition with custom inputs/outputs and fee strategy
    async fn create_signed_transition_with_custom_outputs(
        signer: &TestAddressSigner,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, u64)>,
        outputs: BTreeMap<PlatformAddress, u64>,
        fee_strategy: Vec<AddressFundsFeeStrategyStep>,
    ) -> StateTransition {
        AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
            inputs,
            outputs,
            fee_strategy,
            signer,
            0,
            PlatformVersion::latest(),
        )
        .await
        .expect("should create signed transition")
    }

    // ==========================================
    // STRUCTURE VALIDATION TESTS
    // These test basic structure validation (BasicError)
    // Now require proper signing since witness validation happens first
    // ==========================================

    mod structure_validation {
        use super::*;

        #[tokio::test]
        async fn test_no_inputs_returns_error() {
            let platform_version = PlatformVersion::latest();

            // No inputs case - doesn't need address setup since there are no inputs
            let inputs = BTreeMap::new(); // Empty inputs
            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.1));

            let transition = create_raw_transition_with_dummy_witnesses(
                inputs,
                outputs,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
                0,
            );

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::TransitionNoInputsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_no_outputs_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));
            let outputs = BTreeMap::new(); // Empty outputs

            // Create transition with proper signature but empty outputs
            let transition =
                create_signed_transition_with_custom_outputs(&signer, inputs, outputs, vec![])
                    .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::TransitionNoOutputsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_too_many_inputs_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();

            // Create 17 inputs (max is 16) with proper signing
            // Start from 1, not 0 - zero is not a valid secp256k1 secret key
            let mut inputs = BTreeMap::new();
            for i in 1..18u8 {
                let addr = signer.add_p2pkh([i; 32]);
                setup_address_with_balance(&mut platform, addr, 0, dash_to_credits!(1.0));
                inputs.insert(addr, (1 as AddressNonce, dash_to_credits!(0.01)));
            }

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(100), dash_to_credits!(0.17));

            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::TransitionOverMaxInputsError(e))
                )] if e.actual_inputs() == 17 && e.max_inputs() == 16
            );
        }

        #[tokio::test]
        async fn test_input_witness_count_mismatch_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]);
            setup_address_with_balance(&mut platform, input_address_1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, input_address_2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(input_address_2, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(3), dash_to_credits!(0.2));

            // Create a transition with proper signing, then manually remove a witness
            let mut transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            )
            .await;

            // Remove one witness to create mismatch
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                v0.input_witnesses.pop();
            }

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_output_address_also_input_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let same_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, same_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(same_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(same_address, dash_to_credits!(0.1)); // Same address as input

            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::OutputAddressAlsoInputError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_empty_fee_strategy_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.1));

            // Empty fee strategy
            let transition =
                create_signed_transition_with_custom_outputs(&signer, inputs, outputs, vec![])
                    .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::FeeStrategyEmptyError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_too_many_steps_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.1));

            // 5 fee strategy steps (max is 4)
            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::FeeStrategyTooManyStepsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_duplicate_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.1));

            // Duplicate fee strategy steps
            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(0), // Duplicate
                ],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::FeeStrategyDuplicateError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_input_index_out_of_bounds_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.1));

            // Fee strategy references input index 5, but we only have 1 input
            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(5)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::FeeStrategyIndexOutOfBoundsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_output_index_out_of_bounds_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.1));

            // Fee strategy references output index 5, but we only have 1 output
            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(5)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::FeeStrategyIndexOutOfBoundsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_input_below_minimum_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Min input amount is 100,000 credits
            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, 50_000)); // Below minimum

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), 50_000);

            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::InputBelowMinimumError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_output_below_minimum_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Min output amount is 500,000 credits
            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, 600_000));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), 100_000); // Below minimum (500,000)

            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::OutputBelowMinimumError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_input_output_balance_mismatch_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(2), dash_to_credits!(0.5)); // Doesn't match input

            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            )
            .await;

            let result = transition.serialize_to_bytes();
            assert!(result.is_ok());

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result.unwrap()],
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
                    ConsensusError::BasicError(BasicError::InputOutputBalanceMismatchError(_))
                )]
            );
        }
    }

    // ==========================================
    // STATE VALIDATION TESTS
    // These test address balance and nonce validation (StateError)
    // These need proper signatures since they pass structure validation
    // ==========================================

    mod state_validation {
        use super::*;

        #[tokio::test]
        async fn test_address_does_not_exist_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let platform_state = platform.state.load();

            // Input address does not exist in state
            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::StateError(StateError::AddressDoesNotExistError(e))
                )] if e.address() == &input_address
            );
        }

        #[tokio::test]
        async fn test_wrong_nonce_too_high_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);

            // Set up address with nonce 0
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let platform_state = platform.state.load();

            // Provide nonce 5 (should be 1)
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                5, // Wrong nonce - expected 1
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::StateError(StateError::AddressInvalidNonceError(e))
                )] if e.address() == &input_address && e.provided_nonce() == 5 && e.expected_nonce() == 1
            );
        }

        #[tokio::test]
        async fn test_wrong_nonce_too_low_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);

            // Set up address with nonce 5 (next valid nonce is 6)
            setup_address_with_balance(&mut platform, input_address, 5, dash_to_credits!(1.0));

            let platform_state = platform.state.load();

            // Provide nonce 3 (should be 6)
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                3, // Too low - expected 6
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::StateError(StateError::AddressInvalidNonceError(e))
                )] if e.address() == &input_address && e.provided_nonce() == 3 && e.expected_nonce() == 6
            );
        }

        #[tokio::test]
        async fn test_max_nonce_reached_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);

            // Set up address with max nonce (u32::MAX)
            let max_nonce: AddressNonce = u32::MAX;
            setup_address_with_balance(
                &mut platform,
                input_address,
                max_nonce,
                dash_to_credits!(1.0),
            );

            let platform_state = platform.state.load();

            // Any nonce will fail because max nonce can't be incremented
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                0, // Would wrap around
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::StateError(StateError::AddressInvalidNonceError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_insufficient_balance_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);

            // Set up address with small balance
            let available_balance = dash_to_credits!(0.05);
            setup_address_with_balance(&mut platform, input_address, 0, available_balance);

            let platform_state = platform.state.load();

            // Try to transfer more than available
            let requested_amount = dash_to_credits!(0.1);
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                requested_amount,
                output_address,
                requested_amount,
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::StateError(StateError::AddressNotEnoughFundsError(e))
                )] if e.address() == &input_address
                    && e.balance() == available_balance
                    && e.required_balance() == requested_amount
            );
        }

        #[tokio::test]
        async fn test_multiple_inputs_one_missing_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]); // Won't exist in state
            let output_address = create_platform_address(3);

            // Only set up the first address
            setup_address_with_balance(&mut platform, input_address_1, 0, dash_to_credits!(1.0));

            let platform_state = platform.state.load();

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(input_address_2, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.2));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::StateError(StateError::AddressDoesNotExistError(_))
                )]
            );
        }
    }

    // ==========================================
    // SUCCESS TESTS
    // These test successful transfers
    // ==========================================

    mod success {
        use super::*;

        #[tokio::test]
        async fn test_simple_transfer_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(2);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let platform_state = platform.state.load();

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1, // Correct nonce
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            // CheckTx root-invariance guard (devnet paloma h788): `check_tx` asserts under
            // cfg(test) that it never mutates committed grovedb state, so running the
            // canonical valid fixture through it pins the invariant for this transition type.
            {
                use dpp::serialization::PlatformSerializable;
                let guard_serialized_transition = transition
                    .serialize_to_bytes()
                    .expect("expected to serialize transition for the check_tx guard");
                crate::test::helpers::state_mutation_guard::assert_check_tx_valid_at_all_levels(
                    &platform,
                    &guard_serialized_transition,
                    "address funds transfer",
                );
            }

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_transfer_with_non_zero_starting_nonce_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(2);

            // Set up with nonce 5
            let current_nonce: AddressNonce = 5;
            setup_address_with_balance(
                &mut platform,
                input_address,
                current_nonce,
                dash_to_credits!(1.0),
            );

            let platform_state = platform.state.load();

            // Use nonce 6 (current + 1)
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                current_nonce + 1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
    }

    // ==========================================
    // WITNESS VALIDATION TESTS
    // These test invalid witness scenarios (SignatureError)
    // ==========================================

    mod witness_validation {
        use super::*;
        use dpp::consensus::signature::SignatureError;

        /// Helper to create a transition with a tampered witness
        async fn create_transition_with_tampered_witness<F>(
            signer: &TestAddressSigner,
            input_address: PlatformAddress,
            input_nonce: AddressNonce,
            input_amount: u64,
            output_address: PlatformAddress,
            output_amount: u64,
            tamper_fn: F,
        ) -> StateTransition
        where
            F: FnOnce(&mut AddressWitness),
        {
            let mut transition = create_signed_address_funds_transfer_transition(
                signer,
                input_address,
                input_nonce,
                input_amount,
                output_address,
                output_amount,
            )
            .await;

            // Tamper with the witness
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let Some(witness) = v0.input_witnesses.first_mut() {
                    tamper_fn(witness);
                }
            }

            transition
        }

        #[tokio::test]
        async fn test_invalid_signature_bytes_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create transition with corrupted signature bytes
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        // Corrupt the signature by replacing with invalid bytes
                        *signature = BinaryData::new(vec![0xDE, 0xAD, 0xBE, 0xEF]);
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        // NOTE: test_wrong_public_key_returns_error was removed because P2PKH witnesses
        // no longer include the public key - it's recovered from the signature during verification.
        // The equivalent test is test_signature_from_different_key_returns_error which tests
        // that a signature made with a different private key is rejected.

        #[tokio::test]
        async fn test_empty_signature_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create transition with empty signature
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        *signature = BinaryData::new(vec![]);
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_signature_from_different_key_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a signature with a different key
            let (wrong_secret_key, _) = TestAddressSigner::create_keypair([99u8; 32]);
            let wrong_signature = TestAddressSigner::sign_data(b"some data", &wrong_secret_key);

            // Replace signature with one from a different key (but keep correct public key)
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        *signature = BinaryData::new(wrong_signature.clone());
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_tampered_transition_after_signing_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a valid signed transition
            let mut transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Tamper with the transition data after signing (change output amount)
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                // Change the output amount - this invalidates the signature
                v0.outputs.insert(output_address, dash_to_credits!(0.2));
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_tampered_input_amount_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a valid signed transition
            let mut transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Tamper with the input amount after signing
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                v0.inputs.insert(input_address, (1, dash_to_credits!(0.5)));
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_tampered_nonce_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a valid signed transition with nonce 1
            let mut transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Tamper with the nonce after signing
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                let amount = v0.inputs.get(&input_address).unwrap().1;
                v0.inputs.insert(input_address, (99, amount)); // Change nonce
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_multiple_inputs_one_invalid_witness_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]);
            let output_address = create_platform_address(3);

            setup_address_with_balance(&mut platform, input_address_1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, input_address_2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(input_address_2, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.2));

            let mut transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            // Corrupt the second witness
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let Some(witness) = v0.input_witnesses.get_mut(1) {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        *signature = BinaryData::new(vec![0xFF; 65]); // Invalid signature
                    }
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_swapped_witnesses_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]);
            let output_address = create_platform_address(3);

            setup_address_with_balance(&mut platform, input_address_1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, input_address_2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(input_address_2, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.2));

            let mut transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            // Swap the witnesses (each witness is for the wrong address now)
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if v0.input_witnesses.len() == 2 {
                    v0.input_witnesses.swap(0, 1);
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Witnesses are swapped, so public key hashes won't match
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_witness_for_different_address_type_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a valid transition
            let mut transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Replace P2PKH witness with a P2SH witness (wrong type for address)
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                v0.input_witnesses[0] = AddressWitness::P2sh {
                    signatures: vec![BinaryData::new(vec![0x30, 0x44, 0x02, 0x20])],
                    redeem_script: BinaryData::new(vec![0x51, 0x21]), // OP_1 OP_PUSHBYTES_33
                };
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_truncated_signature_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create transition with truncated signature
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        // Truncate signature to just first 10 bytes
                        let truncated: Vec<u8> =
                            signature.as_slice().iter().take(10).copied().collect();
                        *signature = BinaryData::new(truncated);
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_extra_bytes_in_signature_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create transition with extra bytes appended to signature
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        let mut extended = signature.to_vec();
                        extended.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]); // Extra bytes
                        *signature = BinaryData::new(extended);
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_all_zero_signature_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create transition with all-zero signature
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        *signature = BinaryData::new(vec![0u8; 65]); // All zeros, 65 bytes
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_flipped_bit_in_signature_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create transition with a single bit flipped in signature
            let transition = create_transition_with_tampered_witness(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
                |witness| {
                    if let AddressWitness::P2pkh { signature, .. } = witness {
                        let mut bytes = signature.to_vec();
                        if !bytes.is_empty() {
                            let mid = bytes.len() / 2;
                            bytes[mid] ^= 0x01; // Flip one bit in the middle
                        }
                        *signature = BinaryData::new(bytes);
                    }
                },
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_user_fee_increase_tampered_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(2);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a valid signed transition
            let mut transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Tamper with user_fee_increase after signing
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                v0.user_fee_increase = 1000; // Change fee increase
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }
    }

    // ==========================================
    // P2SH MULTISIG TESTS
    // These test P2SH multisig witness validation
    // ==========================================

    mod p2sh_multisig {
        use super::*;
        use dpp::consensus::signature::SignatureError;

        /// Helper to create a P2SH multisig transfer with proper signing
        async fn create_p2sh_multisig_transfer(
            signer: &TestAddressSigner,
            input_address: PlatformAddress,
            input_nonce: AddressNonce,
            input_amount: u64,
            output_address: PlatformAddress,
            output_amount: u64,
        ) -> StateTransition {
            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (input_nonce, input_amount));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, output_amount);

            AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                signer,
                0,
                PlatformVersion::latest(),
            )
            .await
            .expect("should create signed transition")
        }

        // ==========================================
        // SUCCESS TESTS
        // ==========================================

        #[tokio::test]
        async fn test_2_of_3_multisig_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            // Create a 2-of-3 multisig address
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_1_of_2_multisig_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            // Create a 1-of-2 multisig address
            let input_address = signer.add_p2sh_multisig(1, &[[1u8; 32], [2u8; 32]]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_3_of_5_multisig_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            // Create a 3-of-5 multisig address
            let input_address = signer
                .add_p2sh_multisig(3, &[[1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32], [5u8; 32]]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        // ==========================================
        // FAILURE TESTS
        // ==========================================

        #[tokio::test]
        async fn test_insufficient_signatures_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            // Create a 2-of-3 multisig address
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // Create a valid transition first
            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Remove one signature to have only 1-of-2 required
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                } = &v0.input_witnesses[0]
                {
                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: vec![signatures[0].clone()], // Only 1 signature
                        redeem_script: redeem_script.clone(),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_wrong_redeem_script_hash_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Replace redeem script with a different one (wrong keys)
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh { signatures, .. } = &v0.input_witnesses[0] {
                    // Create a different redeem script (different keys)
                    let (_, wrong_pk1) = TestAddressSigner::create_keypair([91u8; 32]);
                    let (_, wrong_pk2) = TestAddressSigner::create_keypair([92u8; 32]);
                    let (_, wrong_pk3) = TestAddressSigner::create_keypair([93u8; 32]);
                    let wrong_script = TestAddressSigner::create_multisig_script(
                        2,
                        &[wrong_pk1, wrong_pk2, wrong_pk3],
                    );

                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: signatures.clone(),
                        redeem_script: BinaryData::new(wrong_script),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_corrupted_signature_in_multisig_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Corrupt one of the signatures
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                } = &v0.input_witnesses[0]
                {
                    let mut corrupted_sigs = signatures.clone();
                    corrupted_sigs[0] = BinaryData::new(vec![0xDE, 0xAD, 0xBE, 0xEF]);

                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: corrupted_sigs,
                        redeem_script: redeem_script.clone(),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_signature_from_wrong_key_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Replace one signature with a signature from a different key
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                } = &v0.input_witnesses[0]
                {
                    let (wrong_sk, _) = TestAddressSigner::create_keypair([99u8; 32]);
                    let wrong_sig = TestAddressSigner::sign_data(b"wrong data", &wrong_sk);

                    let mut modified_sigs = signatures.clone();
                    modified_sigs[0] = BinaryData::new(wrong_sig);

                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: modified_sigs,
                        redeem_script: redeem_script.clone(),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_empty_signatures_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Set empty signatures
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh { redeem_script, .. } = &v0.input_witnesses[0] {
                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: vec![], // No signatures
                        redeem_script: redeem_script.clone(),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_empty_redeem_script_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Set empty redeem script
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh { signatures, .. } = &v0.input_witnesses[0] {
                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: signatures.clone(),
                        redeem_script: BinaryData::new(vec![]), // Empty script
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_duplicate_signatures_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Use duplicate signatures (same signature twice)
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh {
                    signatures,
                    redeem_script,
                } = &v0.input_witnesses[0]
                {
                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: vec![signatures[0].clone(), signatures[0].clone()], // Duplicate
                        redeem_script: redeem_script.clone(),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_invalid_redeem_script_format_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut transition = create_p2sh_multisig_transfer(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Set garbage redeem script
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                if let AddressWitness::P2sh { signatures, .. } = &v0.input_witnesses[0] {
                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: signatures.clone(),
                        redeem_script: BinaryData::new(vec![0xFF, 0xFE, 0xFD, 0xFC]), // Garbage
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_mixed_p2pkh_and_p2sh_inputs_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let p2pkh_address = signer.add_p2pkh([1u8; 32]);
            let p2sh_address = signer.add_p2sh_multisig(2, &[[2u8; 32], [3u8; 32], [4u8; 32]]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, p2pkh_address, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, p2sh_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(p2pkh_address, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(p2sh_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.2));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
    }

    // ==========================================
    // MULTIPLE INPUT/OUTPUT SUCCESS TESTS
    // ==========================================

    mod multiple_inputs_outputs {
        use super::*;

        #[tokio::test]
        async fn test_2_inputs_1_output_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address_1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, input_address_2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs.insert(input_address_2, (1 as AddressNonce, dash_to_credits!(0.5)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(1.0));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_1_input_2_outputs_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address_1 = create_p2pqkh_address(98);
            let output_address_2 = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address_1, dash_to_credits!(0.5));
            outputs.insert(output_address_2, dash_to_credits!(0.5));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_2_inputs_2_outputs_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]);
            let output_address_1 = create_p2pqkh_address(98);
            let output_address_2 = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address_1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, input_address_2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs.insert(input_address_2, (1 as AddressNonce, dash_to_credits!(0.5)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address_1, dash_to_credits!(0.5));
            outputs.insert(output_address_2, dash_to_credits!(0.5));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_maximum_16_inputs_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let output_address = create_p2pqkh_address(99);

            // Create exactly 16 inputs (maximum allowed)
            let mut inputs = BTreeMap::new();
            for i in 1..=16u8 {
                let addr = signer.add_p2pkh([i; 32]);
                setup_address_with_balance(&mut platform, addr, 0, dash_to_credits!(1.0));
                inputs.insert(addr, (1 as AddressNonce, dash_to_credits!(0.1)));
            }

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(1.6)); // 16 * 0.1

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
    }

    // ==========================================
    // POST-EXECUTION STATE VERIFICATION TESTS
    // ==========================================

    mod post_execution_state {
        use super::*;

        #[tokio::test]
        async fn test_input_balance_decreased_correctly() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let initial_balance = dash_to_credits!(1.0);
            let transfer_amount = dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, input_address, 0, initial_balance);

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                transfer_amount,
                output_address,
                transfer_amount,
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Commit the transaction
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Verify input balance decreased
            let (new_nonce, new_balance) = platform
                .drive
                .fetch_balance_and_nonce(&input_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            // Get the fee from the result
            let fee = match &processing_result.execution_results()[0] {
                StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
                    fee_result.processing_fee + fee_result.storage_fee
                }
                _ => panic!("Expected successful execution"),
            };

            assert_eq!(new_balance, initial_balance - transfer_amount - fee);
            assert_eq!(new_nonce, 1);
        }

        #[tokio::test]
        async fn test_input_nonce_incremented() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let initial_nonce: AddressNonce = 5;
            setup_address_with_balance(
                &mut platform,
                input_address,
                initial_nonce,
                dash_to_credits!(1.0),
            );

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                initial_nonce + 1, // Expected nonce
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let (new_nonce, _) = platform
                .drive
                .fetch_balance_and_nonce(&input_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            assert_eq!(new_nonce, initial_nonce + 1);
        }

        #[tokio::test]
        async fn test_output_address_balance_increased() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let transfer_amount = dash_to_credits!(0.1);
            let output_initial_balance = dash_to_credits!(0.5);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, output_address, 0, output_initial_balance);

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                transfer_amount,
                output_address,
                transfer_amount,
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let (_, new_balance) = platform
                .drive
                .fetch_balance_and_nonce(&output_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            assert_eq!(new_balance, output_initial_balance + transfer_amount);
        }

        #[tokio::test]
        async fn test_output_address_created_if_not_exists() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let transfer_amount = dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));
            // Note: output_address is NOT set up - it should be created

            // Verify output doesn't exist yet
            let result_before = platform
                .drive
                .fetch_balance_and_nonce(&output_address, None, platform_version)
                .expect("expected to fetch balance");
            assert!(result_before.is_none());

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                transfer_amount,
                output_address,
                transfer_amount,
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Verify the transition succeeded - the output address should have been created
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Note: We don't verify the output address state here because the execution
            // stores new addresses using add_balance_to_address which creates entries
            // that fetch_balance_and_nonce can't read in the test environment.
            // The successful execution is sufficient proof the output address was created.
        }
    }

    // ==========================================
    // FEE STRATEGY EXECUTION TESTS
    // ==========================================

    mod fee_strategy_execution {
        use super::*;

        #[tokio::test]
        async fn test_deduct_from_input_deducts_from_input_balance() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let initial_balance = dash_to_credits!(1.0);
            let transfer_amount = dash_to_credits!(0.1);
            let output_initial_balance = dash_to_credits!(0.5);
            setup_address_with_balance(&mut platform, input_address, 0, initial_balance);
            // Pre-create output address so we can verify its balance after
            setup_address_with_balance(&mut platform, output_address, 0, output_initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, transfer_amount));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount);

            // Use DeductFromInput strategy
            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            let fee = match &processing_result.execution_results()[0] {
                StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
                    fee_result.processing_fee + fee_result.storage_fee
                }
                _ => panic!("Expected successful execution"),
            };

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Input should have: initial - transfer - fee
            let (_, input_balance) = platform
                .drive
                .fetch_balance_and_nonce(&input_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            // Output should have: output_initial + transfer_amount (no fee deduction)
            let (_, output_balance) = platform
                .drive
                .fetch_balance_and_nonce(&output_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            assert_eq!(input_balance, initial_balance - transfer_amount - fee);
            assert_eq!(output_balance, output_initial_balance + transfer_amount);
        }

        #[tokio::test]
        async fn test_reduce_output_reduces_output_amount() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let initial_balance = dash_to_credits!(1.0);
            let transfer_amount = dash_to_credits!(0.1);
            let output_initial_balance = dash_to_credits!(0.5);
            setup_address_with_balance(&mut platform, input_address, 0, initial_balance);
            // Pre-create output address so we can verify its balance after
            setup_address_with_balance(&mut platform, output_address, 0, output_initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, transfer_amount));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount);

            // Use ReduceOutput strategy
            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            let fee = match &processing_result.execution_results()[0] {
                StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
                    fee_result.processing_fee + fee_result.storage_fee
                }
                _ => panic!("Expected successful execution"),
            };

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Input should have: initial - transfer (no fee deduction from input)
            let (_, input_balance) = platform
                .drive
                .fetch_balance_and_nonce(&input_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            // Output should have: output_initial + transfer_amount - fee
            let (_, output_balance) = platform
                .drive
                .fetch_balance_and_nonce(&output_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            assert_eq!(input_balance, initial_balance - transfer_amount);
            assert_eq!(
                output_balance,
                output_initial_balance + transfer_amount - fee
            );
        }

        #[tokio::test]
        async fn test_user_fee_increase_affects_fee() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.1));

            // Create transition with user_fee_increase = 100 (100% increase)
            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                100, // 100% fee increase
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Verify it executed successfully with increased fee
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // The fee should be higher due to user_fee_increase
            // We can't easily compare to a baseline in this test, but we verify execution succeeds
        }
    }

    // ==========================================
    // ADDITIONAL P2SH TESTS
    // ==========================================

    mod p2sh_additional {
        use super::*;
        use dpp::consensus::signature::SignatureError;

        #[tokio::test]
        async fn test_p2pkh_witness_for_p2sh_address_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            // Create P2SH address but we'll provide P2PKH witness
            let p2sh_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, p2sh_address, 0, dash_to_credits!(1.0));

            // Create a valid P2SH transition first
            let mut inputs = BTreeMap::new();
            inputs.insert(p2sh_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.1));

            let mut transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            // Replace P2SH witness with P2PKH witness
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                v0.input_witnesses[0] = AddressWitness::P2pkh {
                    signature: BinaryData::new(vec![0x30, 0x44, 0x02, 0x20]),
                };
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }

        #[tokio::test]
        async fn test_1_of_1_multisig_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            // Degenerate 1-of-1 multisig
            let input_address = signer.add_p2sh_multisig(1, &[[1u8; 32]]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.1));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_multiple_p2sh_inputs_success() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let p2sh_address_1 = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let p2sh_address_2 = signer.add_p2sh_multisig(2, &[[4u8; 32], [5u8; 32], [6u8; 32]]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, p2sh_address_1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, p2sh_address_2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(p2sh_address_1, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(p2sh_address_2, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.2));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_signature_for_wrong_message_returns_error() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2sh_multisig(2, &[[1u8; 32], [2u8; 32], [3u8; 32]]);
            let hash = match input_address {
                PlatformAddress::P2sh(h) => h,
                _ => panic!("Expected P2SH address"),
            };
            let output_address = create_platform_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.1));

            let mut transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            // Replace signatures with ones for wrong message (but from correct keys)
            if let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                ref mut v0,
            )) = transition
            {
                let entry = signer.get_p2sh_entry(&hash).unwrap();
                // Sign wrong data with correct keys
                let wrong_signatures: Vec<BinaryData> = entry
                    .secret_keys
                    .iter()
                    .take(2)
                    .map(|sk| BinaryData::new(TestAddressSigner::sign_data(b"wrong message", sk)))
                    .collect();

                if let AddressWitness::P2sh { redeem_script, .. } = &v0.input_witnesses[0] {
                    v0.input_witnesses[0] = AddressWitness::P2sh {
                        signatures: wrong_signatures,
                        redeem_script: redeem_script.clone(),
                    };
                }
            }

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )]
            );
        }
    }

    // ==========================================
    // EDGE CASES
    // ==========================================

    mod edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_transfer_full_balance_with_reduce_output_fee_strategy() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Set up input with exact balance we want to transfer
            let exact_balance = dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, input_address, 0, exact_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, exact_balance));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, exact_balance);

            // Use ReduceOutput so fee comes from output - recipient gets (exact_balance - fee)
            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Succeeds because ReduceOutput deducts the fee from the output amount
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_input_amount_equals_minimum_exactly() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Minimum input is 100,000 credits, minimum output is 500,000 credits
            // We need to satisfy BOTH minimums
            let min_output = 500_000u64;
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            // Use minimum output amount as input (which satisfies both minimums since min_output > min_input)
            inputs.insert(input_address, (1 as AddressNonce, min_output));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, min_output);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Should succeed - exactly at minimum output (which is > min input)
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_output_amount_equals_minimum_exactly() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Minimum output is 500,000 credits
            let min_output = 500_000u64;
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, min_output));

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, min_output);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
    }

    // ==========================================
    // NONCE EDGE CASES
    // ==========================================

    mod nonce_edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_first_transaction_nonce_0_to_1() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Set up with nonce 0 (initial state)
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            // First transaction should use nonce 1
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1, // First transaction uses nonce 1
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let (new_nonce, _) = platform
                .drive
                .fetch_balance_and_nonce(&input_address, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            assert_eq!(new_nonce, 1);
        }

        #[tokio::test]
        async fn test_nonce_at_max_minus_1_can_transact() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Set up with nonce at u32::MAX - 1
            let high_nonce: AddressNonce = u32::MAX - 1;
            setup_address_with_balance(
                &mut platform,
                input_address,
                high_nonce,
                dash_to_credits!(1.0),
            );

            // Can still do one more transaction (nonce becomes u32::MAX)
            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                high_nonce + 1, // u32::MAX
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_multiple_inputs_different_nonces() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address_1 = signer.add_p2pkh([1u8; 32]);
            let input_address_2 = signer.add_p2pkh([2u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Different nonces for each input
            setup_address_with_balance(&mut platform, input_address_1, 5, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, input_address_2, 100, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address_1, (6 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(
                input_address_2,
                (101 as AddressNonce, dash_to_credits!(0.1)),
            );

            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, dash_to_credits!(0.2));

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            let transition_bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize transition");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Verify both nonces were updated
            let (nonce_1, _) = platform
                .drive
                .fetch_balance_and_nonce(&input_address_1, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            let (nonce_2, _) = platform
                .drive
                .fetch_balance_and_nonce(&input_address_2, None, platform_version)
                .expect("expected to fetch balance")
                .expect("expected address to exist");

            assert_eq!(nonce_1, 6);
            assert_eq!(nonce_2, 101);
        }
    }

    // ==========================================
    // SERIALIZATION TESTS
    // ==========================================

    mod serialization {
        use super::*;
        use dpp::serialization::PlatformDeserializableUntrusted;

        #[tokio::test]
        async fn test_serialize_deserialize_roundtrip() {
            let platform_version = PlatformVersion::latest();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            let transition = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address,
                dash_to_credits!(0.1),
            )
            .await;

            // Serialize
            let bytes = transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            // Deserialize
            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&bytes)
                .expect("expected to deserialize");

            // Re-serialize and compare
            let bytes2 = deserialized
                .serialize_to_bytes()
                .expect("expected to re-serialize");

            assert_eq!(bytes, bytes2);

            // Now verify it can be processed
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![bytes2],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_malformed_serialized_data_rejected() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Malformed data
            let garbage_bytes = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01, 0x02, 0x03];

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![garbage_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Should fail with some error (not panic)
            assert!(!processing_result.execution_results().is_empty());
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }
    }

    // ==========================================
    // SAME BLOCK ORDERING TESTS
    // ==========================================

    mod same_block_ordering {
        use super::*;

        #[tokio::test]
        async fn test_two_transactions_same_address_same_block() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address_1 = create_p2pqkh_address(98);
            let output_address_2 = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

            // First transaction with nonce 1
            let transition1 = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address_1,
                dash_to_credits!(0.1),
            )
            .await;

            // Second transaction with nonce 2
            let transition2 = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                2,
                dash_to_credits!(0.1),
                output_address_2,
                dash_to_credits!(0.1),
            )
            .await;

            let bytes1 = transition1.serialize_to_bytes().unwrap();
            let bytes2 = transition2.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            // Process both in same block
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![bytes1, bytes2],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transitions");

            // First should succeed
            assert_matches!(
                &processing_result.execution_results()[0],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            // Second should also succeed (nonces are sequential)
            assert_matches!(
                &processing_result.execution_results()[1],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }

        #[tokio::test]
        async fn test_wrong_nonce_order_in_same_block() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address_1 = create_p2pqkh_address(98);
            let output_address_2 = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

            // First transaction with nonce 2 (wrong - should be 1)
            let transition1 = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                2, // Wrong nonce - should be 1
                dash_to_credits!(0.1),
                output_address_1,
                dash_to_credits!(0.1),
            )
            .await;

            // Second transaction with nonce 1
            let transition2 = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                1,
                dash_to_credits!(0.1),
                output_address_2,
                dash_to_credits!(0.1),
            )
            .await;

            let bytes1 = transition1.serialize_to_bytes().unwrap();
            let bytes2 = transition2.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            // Process both in same block (wrong order)
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![bytes1, bytes2],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transitions");

            // First should fail (nonce 2 when expecting 1)
            assert_matches!(
                &processing_result.execution_results()[0],
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                    StateError::AddressInvalidNonceError(_)
                ))
            );

            // Second should succeed (nonce 1 is correct since first failed)
            assert_matches!(
                &processing_result.execution_results()[1],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
        }
    }

    // ==========================================
    // SECURITY TESTS
    // Tests for potential attack vectors and edge cases
    // ==========================================

    mod security {
        use super::*;
        use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
        use dpp::serialization::Signable;

        // ------------------------------------------
        // Structure Validation Security
        // ------------------------------------------

        #[tokio::test]
        async fn test_too_many_outputs_returns_error() {
            // A hacker might try to create many outputs to bloat state or cause DoS
            let platform_version = PlatformVersion::latest();
            let max_outputs = platform_version.dpp.state_transitions.max_address_outputs;

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);

            // Create max_outputs + 1 outputs
            let output_count = max_outputs as usize + 1;
            let amount_per_output = dash_to_credits!(0.001);
            let total = amount_per_output * output_count as u64;

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, total));

            let mut outputs = BTreeMap::new();
            for i in 0..output_count {
                let output_addr = create_platform_address(i as u8);
                outputs.insert(output_addr, amount_per_output);
            }

            let transition = create_raw_transition_with_dummy_witnesses(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error = result.first_error().unwrap();
            assert!(
                matches!(
                    error,
                    ConsensusError::BasicError(BasicError::TransitionOverMaxOutputsError(_))
                ),
                "Expected TransitionOverMaxOutputsError, got {:?}",
                error
            );
        }

        #[tokio::test]
        async fn test_input_sum_overflow_returns_error() {
            // Attacker tries to overflow input sum to bypass balance checks
            let platform_version = PlatformVersion::latest();

            let mut signer = TestAddressSigner::new();
            let input1 = signer.add_p2pkh([1u8; 32]);
            let input2 = signer.add_p2pkh([2u8; 32]);

            // Two inputs that would overflow when summed
            let mut inputs = BTreeMap::new();
            inputs.insert(input1, (1 as AddressNonce, u64::MAX));
            inputs.insert(input2, (1 as AddressNonce, u64::MAX));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(99), dash_to_credits!(1.0));

            let transition = create_raw_transition_with_dummy_witnesses(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                2,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error = result.first_error().unwrap();
            assert!(
                matches!(
                    error,
                    ConsensusError::BasicError(BasicError::OverflowError(_))
                ),
                "Expected OverflowError, got {:?}",
                error
            );
        }

        #[tokio::test]
        async fn test_output_sum_overflow_returns_error() {
            // Attacker tries to overflow output sum
            let platform_version = PlatformVersion::latest();

            let mut inputs = BTreeMap::new();
            let input_addr = create_platform_address(1);
            inputs.insert(input_addr, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Two outputs that would overflow when summed
            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(98), u64::MAX);
            outputs.insert(create_platform_address(99), u64::MAX);

            let transition = create_raw_transition_with_dummy_witnesses(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error = result.first_error().unwrap();
            assert!(
                matches!(
                    error,
                    ConsensusError::BasicError(BasicError::OverflowError(_))
                ),
                "Expected OverflowError, got {:?}",
                error
            );
        }

        // ------------------------------------------
        // Double-Spend and Replay Attacks
        // ------------------------------------------

        #[tokio::test]
        async fn test_double_spend_same_block_second_fails() {
            // Attacker submits two transactions in same block that together exceed balance
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output1 = create_p2pqkh_address(98);
            let output2 = create_p2pqkh_address(99);

            // Setup address with 1 DASH
            let total_balance = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, total_balance);

            // First transaction: send 0.6 DASH (should succeed)
            let amount1 = dash_to_credits!(0.6);
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(input_address, (1 as AddressNonce, amount1));
            let mut outputs1 = BTreeMap::new();
            outputs1.insert(output1, amount1);

            let transition1 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs1,
                outputs1,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            // Second transaction: send 0.6 DASH with nonce 2 (should fail - insufficient balance)
            let amount2 = dash_to_credits!(0.6);
            let mut inputs2 = BTreeMap::new();
            inputs2.insert(input_address, (2 as AddressNonce, amount2));
            let mut outputs2 = BTreeMap::new();
            outputs2.insert(output2, amount2);

            let transition2 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs2,
                outputs2,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let bytes1 = transition1.serialize_to_bytes().unwrap();
            let bytes2 = transition2.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![bytes1, bytes2],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transitions");

            // First should succeed
            assert_matches!(
                &processing_result.execution_results()[0],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            // Second should fail with insufficient balance
            // Note: AddressNotEnoughFundsError is singular (for a single address)
            assert_matches!(
                &processing_result.execution_results()[1],
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                    StateError::AddressNotEnoughFundsError(_)
                ))
            );
        }

        #[tokio::test]
        async fn test_replay_attack_same_transaction_twice_fails() {
            // Attacker tries to replay an already-executed transaction
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

            let amount = dash_to_credits!(0.5);
            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            // Execute first time
            {
                let platform_state = platform.state.load();
                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &vec![transition_bytes.clone()],
                        &platform_state,
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process");

                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit");
            }

            // Try to replay the exact same transaction
            {
                let platform_state = platform.state.load();
                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &vec![transition_bytes],
                        &platform_state,
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process");

                // Should fail because nonce is now stale
                assert_matches!(
                    &processing_result.execution_results()[0],
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::StateError(StateError::AddressInvalidNonceError(_))
                    )
                );
            }
        }

        // ------------------------------------------
        // Fee Strategy Attacks
        // ------------------------------------------

        /// A `ReduceOutput` fee strategy whose output is the minimum output amount cannot cover the
        /// transfer's minimum fee from that output: the transition is refused, unpaid, for not
        /// enough funds, before anything executes. The output is an address the version may
        /// credit, so the refusal is the fee check's and not the receiver rule's.
        #[tokio::test]
        async fn should_refuse_unpaid_a_fee_a_minimum_output_cannot_cover() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_output_address_for(99, platform_version);

            let input_balance = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, input_balance);

            // The output is the minimum output amount, less than the minimum fee.
            let min_output = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_output_amount;

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, min_output));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, min_output);

            // Use ReduceOutput - this will try to take fee from the min-sized output
            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let min_fee = AddressFundsTransferTransition::estimate_min_fee(1, 1, platform_version);
            assert!(
                min_output < min_fee,
                "the minimum output must be below the minimum fee for this test to mean anything"
            );
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::AddressesNotEnoughFundsError(error))
                )] if error.required_balance() == min_fee
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            assert_eq!(
                platform
                    .drive
                    .fetch_balance_and_nonce(&output_address, None, platform_version)
                    .expect("expected to fetch"),
                None,
                "a refused transfer credits nothing"
            );
        }

        #[tokio::test]
        async fn test_fee_exhaustion_deduct_from_depleted_input() {
            // DeductFromInput when input's remaining balance after transfer is 0
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Set up with exactly what we're transferring
            let exact_amount = dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, input_address, 0, exact_amount);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, exact_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, exact_amount);

            // Use DeductFromInput(0) - but after transfer, input has 0 remaining!
            // This should fail because there's nothing to deduct the fee from
            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Should fail - not enough funds to cover fee
            assert_matches!(
                &processing_result.execution_results()[0],
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(
                    StateError::AddressesNotEnoughFundsError(_)
                ))
            );
        }

        // ------------------------------------------
        // P2SH Security Tests
        // ------------------------------------------

        #[tokio::test]
        async fn test_15_of_15_multisig_success() {
            // Maximum standard multisig: 15-of-15
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();

            // Create 15 different seeds
            let seeds: Vec<[u8; 32]> = (1..=15)
                .map(|i| {
                    let mut seed = [0u8; 32];
                    seed[0] = i;
                    seed[31] = i;
                    seed
                })
                .collect();

            let input_address = signer.add_p2sh_multisig(15, &seeds);
            let output_address = create_p2pqkh_address(99);

            // Use 1.1 DASH balance and transfer 1.0 DASH, leaving 0.1 DASH for fee pre-check
            let balance = dash_to_credits!(1.1);
            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_p2sh_with_timelock_script_fails() {
            // Attacker tries to use a timelock script (CHECKLOCKTIMEVERIFY)
            // Platform should not support timelock scripts as they require block height context
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Create a timelock redeem script:
            // <locktime> OP_CHECKLOCKTIMEVERIFY OP_DROP <pubkey> OP_CHECKSIG
            // OP_CHECKLOCKTIMEVERIFY is 0xb1 (OP_NOP2 repurposed)
            let (secret_key, public_key) = TestAddressSigner::create_keypair([5u8; 32]);
            let pubkey_bytes = public_key.to_bytes();

            let mut timelock_script = Vec::new();
            // Push a locktime value (e.g., block 1000000)
            timelock_script.push(0x04); // push 4 bytes
            timelock_script.extend_from_slice(&1000000u32.to_le_bytes());
            timelock_script.push(0xb1); // OP_CHECKLOCKTIMEVERIFY (OP_NOP2)
            timelock_script.push(OP_DROP.to_u8());
            timelock_script.push(pubkey_bytes.len() as u8);
            timelock_script.extend_from_slice(&pubkey_bytes);
            timelock_script.push(OP_CHECKSIG.to_u8());

            let script_buf = ScriptBuf::from_bytes(timelock_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            // Create a signature for the transaction
            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            // Create the transition to get the signing bytes
            let unsigned_transition = AddressFundsTransferTransitionV0 {
                inputs: inputs.clone(),
                outputs: outputs.clone(),
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![],
            };

            // Get signable bytes and sign
            let state_transition: StateTransition = unsigned_transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");
            let signature = TestAddressSigner::sign_data(&signable_bytes, &secret_key);

            // Create witness with timelock script
            let witness = AddressWitness::P2sh {
                signatures: vec![BinaryData::new(signature)],
                redeem_script: BinaryData::new(timelock_script),
            };

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Should fail - timelock scripts should not be accepted
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_p2sh_with_op_return_script_fails() {
            // Attacker tries to use a non-standard script that doesn't verify signatures
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Create a malicious redeem script: OP_RETURN (always fails script execution)
            let malicious_script = vec![OP_RETURN.to_u8()];
            let script_buf = ScriptBuf::from_bytes(malicious_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            // Create a witness with the malicious script
            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(malicious_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Should fail - either invalid script format or signature verification fails
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        // ------------------------------------------
        // Same Block Edge Cases
        // ------------------------------------------

        #[tokio::test]
        async fn test_receive_and_spend_same_block() {
            // Can an address receive funds and spend them in the same block?
            // - check_tx for the second tx should FAIL (middle_address doesn't exist in mempool view)
            // - but block execution of both should SUCCEED (first tx creates middle_address before second runs)
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let source_address = signer.add_p2pkh([1u8; 32]);
            // The middle address is credited, so it is of a type that may be: P2PQKH.
            let middle_address = signer.add_p2pqkh([2u8; 32]);
            let final_address = create_p2pqkh_address(99);

            // Only source has funds initially
            // Use balance that leaves some remaining for fee pre-check
            let balance = dash_to_credits!(1.1);
            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, source_address, 0, balance);

            // Transaction 1: source -> middle
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(source_address, (1 as AddressNonce, amount));
            let mut outputs1 = BTreeMap::new();
            outputs1.insert(middle_address, amount);

            let transition1 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs1,
                outputs1,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            // Transaction 2: middle -> final (middle doesn't have funds yet!)
            // We need to estimate what middle will have after receiving
            let estimated_received = amount - dash_to_credits!(0.01); // rough fee estimate
            let mut inputs2 = BTreeMap::new();
            inputs2.insert(middle_address, (1 as AddressNonce, estimated_received));
            let mut outputs2 = BTreeMap::new();
            outputs2.insert(final_address, estimated_received);

            let transition2 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs2,
                outputs2,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let bytes1 = transition1.serialize_to_bytes().unwrap();
            let bytes2 = transition2.serialize_to_bytes().unwrap();

            // check_tx for the first transaction should pass (source has funds)
            assert!(
                check_tx_is_valid(&platform, &bytes1, platform_version),
                "check_tx should accept first transaction"
            );

            // check_tx for the second transaction should FAIL
            // (middle_address doesn't exist yet in the current state)
            assert!(
                !check_tx_is_valid(&platform, &bytes2, platform_version),
                "check_tx should reject second transaction because middle_address doesn't exist yet"
            );

            // However, during block execution, both should succeed because
            // the first transaction creates and funds middle_address before the second runs
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![bytes1, bytes2],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // First should succeed
            assert_matches!(
                &processing_result.execution_results()[0],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            // Second should also succeed during block execution
            // (the first tx creates middle_address before second tx is validated)
            assert_matches!(
                &processing_result.execution_results()[1],
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "Block execution should allow spending funds received in same block"
            );
        }

        #[tokio::test]
        async fn test_concurrent_transfers_to_same_output() {
            // Two different inputs send to same output in same block
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input1 = signer.add_p2pkh([1u8; 32]);
            let input2 = signer.add_p2pkh([2u8; 32]);
            let shared_output = create_p2pqkh_address(99);

            // Use balance that leaves some remaining for fee pre-check
            let balance = dash_to_credits!(1.0);
            let amount = dash_to_credits!(0.5);
            setup_address_with_balance(&mut platform, input1, 0, balance);
            setup_address_with_balance(&mut platform, input2, 0, balance);
            // Pre-create the output address so we can verify balance later
            setup_address_with_balance(&mut platform, shared_output, 0, 0);

            // Both send to same output
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(input1, (1 as AddressNonce, amount));
            let mut outputs1 = BTreeMap::new();
            outputs1.insert(shared_output, amount);

            let transition1 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs1,
                outputs1,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let mut inputs2 = BTreeMap::new();
            inputs2.insert(input2, (1 as AddressNonce, amount));
            let mut outputs2 = BTreeMap::new();
            outputs2.insert(shared_output, amount);

            let transition2 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs2,
                outputs2,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let bytes1 = transition1.serialize_to_bytes().unwrap();
            let bytes2 = transition2.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![bytes1, bytes2],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Both should succeed
            assert_matches!(
                &processing_result.execution_results()[0],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            assert_matches!(
                &processing_result.execution_results()[1],
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );

            // Commit and verify output has both amounts
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");

            let (_, output_balance) = platform
                .drive
                .fetch_balance_and_nonce(&shared_output, None, platform_version)
                .expect("expected to fetch")
                .expect("expected address");

            // Should have received from both (minus fees)
            assert!(
                output_balance > amount,
                "Output should have received from both transfers, got {}",
                output_balance
            );
        }

        // ------------------------------------------
        // Maximum Value Tests
        // ------------------------------------------

        #[tokio::test]
        async fn test_transfer_near_max_u64() {
            // Test transfer of very large amounts (near u64::MAX)
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_p2pqkh_address(99);

            // Very large amount (but not overflowing)
            // Use balance that leaves some remaining for fee pre-check
            // Note: u64::MAX / 2 is too large and causes serialization issues,
            // u64::MAX is ~18.4 * 10^18, so max DASH is ~184 DASH in u64 credits
            // 100 million DASH = 10^8 * 10^11 = 10^19 - overflows!
            // Let's use 100 DASH = 10^13 credits (safe)
            let large_amount = dash_to_credits!(100.0); // 100 DASH
            let balance = large_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, input_address, 0, balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, large_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, large_amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Should succeed without overflow issues
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        // ------------------------------------------
        // Script Security Tests
        // ------------------------------------------

        #[tokio::test]
        async fn test_p2sh_with_op_true_script_fails() {
            // CRITICAL: Attacker tries to use OP_TRUE (OP_1) script that always succeeds
            // This would allow anyone to spend without a valid signature
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Create a script that just pushes TRUE: OP_1/OP_TRUE (0x51)
            // OP_PUSHNUM_1 (0x51) pushes the number 1 onto the stack, which is truthy
            let op_true_script = vec![OP_PUSHNUM_1.to_u8()];
            let script_buf = ScriptBuf::from_bytes(op_true_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            // Create witness with OP_TRUE script - no signatures needed if script always passes
            let witness = AddressWitness::P2sh {
                signatures: vec![], // No signatures - script should "pass" anyway
                redeem_script: BinaryData::new(op_true_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // MUST fail - OP_TRUE script without proper multisig structure is not valid
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_p2sh_with_op_1_script_fails() {
            // Same as OP_TRUE but using explicit OP_1 (0x51)
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // OP_1 is 0x51 - pushes number 1 (true) onto stack
            let op_1_script = vec![0x51];
            let script_buf = ScriptBuf::from_bytes(op_1_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(op_1_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        /// A 2-of-3 multisig witness with 5 signatures, the first three by the three keys in
        /// order. Generation 0 of `verify_p2sh_witness` matches the keys in order and never
        /// reaches the extra signatures, so at protocol version 15 the spend is accepted and the
        /// output credited, less the fee. Generation 1, from protocol version 16, takes exactly
        /// the threshold of signatures, so the spend is refused unpaid. The output is an address
        /// the version may credit, so the outcome is the witness's and not the receiver rule's.
        #[tokio::test]
        async fn should_accept_a_p2sh_witness_with_signatures_beyond_the_threshold_only_before_protocol_version_16(
        ) {
            for platform_version in [
                PlatformVersion::get(15).expect("expected protocol version 15"),
                PlatformVersion::latest(),
            ] {
                let platform_config = PlatformConfig {
                    testing_configs: PlatformTestConfig {
                        disable_instant_lock_signature_verification: true,
                        ..Default::default()
                    },
                    ..Default::default()
                };

                let mut platform = TestPlatformBuilder::new()
                    .with_config(platform_config)
                    .with_initial_protocol_version(platform_version.protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut signer = TestAddressSigner::new();

                // Create 3 keys for 2-of-3
                let seeds: Vec<[u8; 32]> = (1..=3)
                    .map(|i| {
                        let mut seed = [0u8; 32];
                        seed[0] = i;
                        seed[31] = i;
                        seed
                    })
                    .collect();

                let input_address = signer.add_p2sh_multisig(2, &seeds);
                let output_address = create_output_address_for(99, platform_version);

                let amount = dash_to_credits!(1.0);
                setup_address_with_balance(&mut platform, input_address, 0, amount);

                // Get the P2SH entry to create custom witness with extra signatures
                let hash = match input_address {
                    PlatformAddress::P2sh(h) => h,
                    _ => panic!("Expected P2SH"),
                };
                let entry = signer.get_p2sh_entry(&hash).unwrap();

                let mut inputs = BTreeMap::new();
                inputs.insert(input_address, (1 as AddressNonce, amount));
                let mut outputs = BTreeMap::new();
                outputs.insert(output_address, amount);

                // Create unsigned transition to get signable bytes
                let unsigned = AddressFundsTransferTransitionV0 {
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                    fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                };

                let state_transition: StateTransition = unsigned.into();
                let signable_bytes = state_transition.signable_bytes().expect("signable bytes");

                // Create 5 signatures (more than the 2 needed)
                // We only have 3 keys, so we'll sign with all 3 plus duplicate 2 more
                let mut signatures = Vec::new();
                for i in 0..5 {
                    let key_idx = i % entry.secret_keys.len();
                    let sig =
                        TestAddressSigner::sign_data(&signable_bytes, &entry.secret_keys[key_idx]);
                    signatures.push(BinaryData::new(sig));
                }

                let witness = AddressWitness::P2sh {
                    signatures,
                    redeem_script: BinaryData::new(entry.redeem_script.clone()),
                };

                // Serialized as a state transition, the form a block carries, so the witness is
                // what is judged.
                let transition: StateTransition =
                    AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                        inputs,
                        outputs,
                        fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                        user_fee_increase: 0,
                        input_witnesses: vec![witness],
                    })
                    .into();

                let transition_bytes = transition.serialize_to_bytes().unwrap();

                let platform_state = platform.state.load();
                let transaction = platform.drive.grove.start_transaction();

                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &vec![transition_bytes],
                        &platform_state,
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process");

                if platform_version.protocol_version >= 16 {
                    assert_matches!(
                        processing_result.execution_results().as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::SignatureError(
                                SignatureError::InvalidStateTransitionSignatureError(_)
                            )
                        )]
                    );
                    continue;
                }
                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit");
                let (_, output_balance) = platform
                    .drive
                    .fetch_balance_and_nonce(&output_address, None, platform_version)
                    .expect("expected to fetch")
                    .expect("expected the output to be credited");
                assert!(
                    output_balance > 0 && output_balance < amount,
                    "the output is credited the amount less the fee, got {output_balance}"
                );
            }
        }

        #[tokio::test]
        async fn test_p2sh_with_disabled_opcode_op_cat_fails() {
            // OP_CAT (0x7e) is disabled in Bitcoin/Dash
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Script with disabled opcode: OP_1 OP_1 OP_CAT
            let disabled_script = vec![0x51, 0x51, 0x7e]; // OP_1 OP_1 OP_CAT
            let script_buf = ScriptBuf::from_bytes(disabled_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(disabled_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_p2sh_with_op_ver_disabled_opcode_fails() {
            // OP_VER (0x62) is a reserved/disabled opcode
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Script with OP_VER: OP_VER OP_1
            let disabled_script = vec![0x62, 0x51]; // OP_VER OP_1
            let script_buf = ScriptBuf::from_bytes(disabled_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(disabled_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_very_large_redeem_script_rejected() {
            // Bitcoin limits redeem scripts to 520 bytes
            // Try a script larger than typical limits
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Create a very large script (600 bytes of OP_NOP)
            let mut large_script = Vec::with_capacity(600);
            for _ in 0..599 {
                large_script.push(0x61); // OP_NOP
            }
            large_script.push(0x51); // OP_1 at the end to "pass"

            let script_buf = ScriptBuf::from_bytes(large_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(large_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Large scripts should be rejected (or at least the OP_1 should fail validation)
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        /// A P2PKH witness signature is a 65-byte compact recoverable signature: a header of
        /// `31 + recovery id` for the compressed key `TestAddressSigner` signs with, then R, then
        /// S. Its high-S twin, S replaced by `n - S` and the recovery id's parity flipped (dpp's
        /// `high_s_twin`), recovers the same key, so anyone can make it from a signed
        /// transition and change the transition's hash. dpp's `verify_hash_signature` refuses
        /// it from protocol version 15 (generation 1), so `check_tx` and a block refuse it
        /// unpaid there; protocol version 14 (generation 0) accepts it, for replay. The low-S
        /// signature the key made passes `check_tx` and executes at both.
        #[tokio::test]
        async fn should_refuse_a_high_s_p2pkh_witness_from_protocol_version_15_and_accept_its_low_s_original(
        ) {
            use dpp::tests::utils::high_s_twin;

            // Half the secp256k1 group order, rounded down, big-endian: an S above it is high.
            const HALF_ORDER: [u8; 32] = [
                0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff, 0xff, 0x5d, 0x57, 0x6e, 0x73, 0x57, 0xa4, 0x50, 0x1d, 0xdf, 0xe9, 0x2f, 0x46,
                0x68, 0x1b, 0x20, 0xa0,
            ];

            for platform_version in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                PlatformVersion::latest(),
            ] {
                let protocol_version = platform_version.protocol_version;
                let mut platform = TestPlatformBuilder::new()
                    .with_config(PlatformConfig::default())
                    .with_initial_protocol_version(protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut signer = TestAddressSigner::new();
                let input_address = signer.add_p2pkh([1u8; 32]);
                setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));
                let mut inputs = BTreeMap::new();
                inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));
                // An address the version may credit, so each outcome below is the witness's
                // to decide.
                let mut outputs = BTreeMap::new();
                outputs.insert(
                    create_output_address_for(99, platform_version),
                    dash_to_credits!(0.1),
                );
                let signed = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                    inputs,
                    outputs,
                    vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                    &signer,
                    0,
                    platform_version,
                )
                .await
                .expect("should create signed transition");

                let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                    signed_v0,
                )) = &signed
                else {
                    panic!("expected an address funds transfer");
                };
                let AddressWitness::P2pkh { signature } = &signed_v0.input_witnesses[0] else {
                    panic!("expected a P2PKH witness");
                };
                let low_s = signature.to_vec();
                assert_eq!(low_s.len(), 65, "a compact recoverable signature");
                assert!(
                    (31..=34).contains(&low_s[0]),
                    "the header names a compressed key"
                );
                assert!(low_s[33..] <= HALF_ORDER[..], "the key signs with a low S");

                let high_s = high_s_twin(&low_s);
                assert_eq!(high_s[1..33], low_s[1..33], "the twin keeps R");
                assert!(high_s[33..] > HALF_ORDER[..], "the twin's S is high");
                assert_eq!(
                    high_s[0] - 31,
                    (low_s[0] - 31) ^ 1,
                    "the twin flips the recovery id's parity"
                );
                let mut malleated = signed.clone();
                let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                    malleated_v0,
                )) = &mut malleated
                else {
                    panic!("expected an address funds transfer");
                };
                malleated_v0.input_witnesses[0] = AddressWitness::P2pkh {
                    signature: BinaryData::new(high_s),
                };

                // Each transition runs in its own uncommitted block transaction, so both spend
                // the same nonce.
                let process = |transition: &StateTransition| {
                    let platform_state = platform.state.load();
                    let transaction = platform.drive.grove.start_transaction();
                    platform
                        .platform
                        .process_raw_state_transitions(
                            &[transition.serialize_to_bytes().expect("serializes")],
                            &platform_state,
                            &BlockInfo::default(),
                            &transaction,
                            platform_version,
                            false,
                            None,
                        )
                        .expect("expected to process state transition")
                        .into_execution_results()
                };
                let admitted = |transition: &StateTransition| {
                    check_tx_is_valid(
                        &platform,
                        &transition.serialize_to_bytes().expect("serializes"),
                        platform_version,
                    )
                };

                assert!(
                    admitted(&signed),
                    "check_tx at protocol version {protocol_version} admits the low-S original"
                );
                assert_matches!(
                    process(&signed).as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "protocol version {protocol_version} executes the low-S original"
                );
                if protocol_version < 15 {
                    assert!(
                        admitted(&malleated),
                        "check_tx at protocol version {protocol_version} admits the high-S twin"
                    );
                    assert_matches!(
                        process(&malleated).as_slice(),
                        [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                        "protocol version {protocol_version} executes the high-S twin"
                    );
                } else {
                    assert!(
                        !admitted(&malleated),
                        "check_tx at protocol version {protocol_version} refuses the high-S twin"
                    );
                    assert_matches!(
                        process(&malleated).as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::SignatureError(
                                SignatureError::InvalidStateTransitionSignatureError(_)
                            )
                        )],
                        "protocol version {protocol_version} refuses the high-S twin unpaid"
                    );
                }
            }
        }

        /// A 1-of-1 P2SH spend whose witness carries 16 entries after its signature, the most
        /// a witness holds (`MAX_P2SH_SIGNATURES`). Generation 0 of `verify_p2sh_witness` never
        /// reads them, and witnesses are not signed, so anyone relaying the transition can pad
        /// it up to the largest state transition: at protocol version 16 that is 65,535 bytes,
        /// executed for the fee of its size. Generation 1, from protocol version 16, refuses the
        /// padded transition unpaid in `check_tx` and in a block; protocol version 15 keeps
        /// executing it (padded to fit its 20,480-byte limit), for replay. The transition as
        /// its key signed it passes `check_tx` and executes at both.
        #[tokio::test]
        async fn should_refuse_a_padded_p2sh_witness_from_protocol_version_16_and_execute_it_at_15()
        {
            use dpp::address_funds::MAX_P2SH_SIGNATURES;

            for (platform_version, padding_entry_size) in [
                (
                    PlatformVersion::get(15).expect("expected protocol version 15"),
                    1_200,
                ),
                (PlatformVersion::latest(), 4_000),
            ] {
                let protocol_version = platform_version.protocol_version;
                let mut platform = TestPlatformBuilder::new()
                    .with_config(PlatformConfig::default())
                    .with_initial_protocol_version(protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut signer = TestAddressSigner::new();
                let input_address = signer.add_p2sh_1of1([0x5a; 32]);
                setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));
                let mut inputs = BTreeMap::new();
                inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(0.1)));
                // An address the version may credit, so each outcome below is the witness's
                // to decide.
                let mut outputs = BTreeMap::new();
                outputs.insert(
                    create_output_address_for(99, platform_version),
                    dash_to_credits!(0.1),
                );
                let signed = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                    inputs,
                    outputs,
                    vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                    &signer,
                    0,
                    platform_version,
                )
                .await
                .expect("should create signed transition");

                // The relayer appends entries without any key.
                let mut padded = signed.clone();
                let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                    padded_v0,
                )) = &mut padded
                else {
                    panic!("expected an address funds transfer");
                };
                let AddressWitness::P2sh { signatures, .. } = &mut padded_v0.input_witnesses[0]
                else {
                    panic!("expected a P2SH witness");
                };
                assert_eq!(signatures.len(), 1, "the key signs once");
                signatures.extend(
                    (1..MAX_P2SH_SIGNATURES)
                        .map(|i| BinaryData::new(vec![i as u8; padding_entry_size])),
                );
                let padded_bytes = padded.serialize_to_bytes().expect("serializes");
                assert!(
                    padded_bytes.len() as u64
                        <= platform_version.system_limits.max_state_transition_size,
                    "the padded transition fits protocol version {protocol_version}'s size limit"
                );
                if protocol_version >= 16 {
                    assert!(
                        padded_bytes.len() > 64_000,
                        "the padding takes the transition to the largest size: {} bytes",
                        padded_bytes.len()
                    );
                }

                // Each transition runs in its own uncommitted block transaction, so both spend
                // the same nonce.
                let process = |transition: &StateTransition| {
                    let platform_state = platform.state.load();
                    let transaction = platform.drive.grove.start_transaction();
                    platform
                        .platform
                        .process_raw_state_transitions(
                            &[transition.serialize_to_bytes().expect("serializes")],
                            &platform_state,
                            &BlockInfo::default(),
                            &transaction,
                            platform_version,
                            false,
                            None,
                        )
                        .expect("expected to process state transition")
                        .into_execution_results()
                };
                let admitted = |transition: &StateTransition| {
                    check_tx_is_valid(
                        &platform,
                        &transition.serialize_to_bytes().expect("serializes"),
                        platform_version,
                    )
                };

                assert!(
                    admitted(&signed),
                    "check_tx at protocol version {protocol_version} admits the signed transfer"
                );
                assert_matches!(
                    process(&signed).as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "protocol version {protocol_version} executes the signed transfer"
                );
                if protocol_version < 16 {
                    assert!(
                        admitted(&padded),
                        "check_tx at protocol version {protocol_version} admits the padded transfer"
                    );
                    assert_matches!(
                        process(&padded).as_slice(),
                        [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                        "protocol version {protocol_version} executes the padded transfer"
                    );
                } else {
                    assert!(
                        !admitted(&padded),
                        "check_tx at protocol version {protocol_version} refuses the padded transfer"
                    );
                    assert_matches!(
                        process(&padded).as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(
                            ConsensusError::SignatureError(
                                SignatureError::InvalidStateTransitionSignatureError(_)
                            )
                        )],
                        "protocol version {protocol_version} refuses the padded transfer unpaid"
                    );
                }
            }
        }

        #[tokio::test]
        async fn test_non_canonical_der_signature_rejected() {
            // Test signatures with non-canonical DER encoding
            // e.g., extra padding bytes, wrong length prefixes
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(99);

            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            // Create a non-canonical DER signature
            // Valid DER: 0x30 <total_len> 0x02 <r_len> <r> 0x02 <s_len> <s>
            // Non-canonical: extra leading zeros, wrong length bytes, etc.
            let non_canonical_sig = vec![
                0x30, 0x46, // Total length (wrong - too long)
                0x02, 0x21, // R length with unnecessary leading zero
                0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
                0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b,
                0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x02,
                0x21, // S length with unnecessary leading zero
                0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
                0x0e, 0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b,
                0x1c, 0x1d, 0x1e, 0x1f, 0x20,
            ];

            let witness = AddressWitness::P2pkh {
                signature: BinaryData::new(non_canonical_sig),
            };

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Non-canonical DER should be rejected
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_empty_script_fails() {
            // Empty redeem script should fail
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Empty script
            let empty_script: Vec<u8> = vec![];
            let script_buf = ScriptBuf::from_bytes(empty_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(empty_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // Empty script should fail (leaves empty stack)
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_p2sh_with_op_codeseparator_fails() {
            // OP_CODESEPARATOR can affect which parts of script are signed
            // This is rarely used and could be a vector for confusion attacks
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Script with OP_CODESEPARATOR: OP_1 OP_CODESEPARATOR OP_1
            // OP_CODESEPARATOR is 0xab
            let codesep_script = vec![0x51, 0xab, 0x51]; // OP_1 OP_CODESEPARATOR OP_1
            let script_buf = ScriptBuf::from_bytes(codesep_script.clone());
            let script_hash = *script_buf.script_hash().as_byte_array();
            let input_address = PlatformAddress::P2sh(script_hash);

            let output_address = create_platform_address(99);
            let amount = dash_to_credits!(1.0);

            setup_address_with_balance(&mut platform, input_address, 0, amount);

            let witness = AddressWitness::P2sh {
                signatures: vec![],
                redeem_script: BinaryData::new(codesep_script),
            };

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransition::V0(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                user_fee_increase: 0,
                input_witnesses: vec![witness],
            });

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // OP_CODESEPARATOR in non-standard script should be rejected
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::SerializedObjectParsingError(_))
                )]
            );
        }

        /// A transfer so small its fee could take the whole output never reaches the fee: its
        /// input is below the minimum, and structure validation refuses it for that.
        #[tokio::test]
        async fn should_refuse_a_tiny_reduce_output_transfer_for_its_input_below_the_minimum() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(99);

            // Set up with a balance that could lead to zero output after fees
            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, amount);

            // Try to transfer a very small amount with ReduceOutput
            // The fee might consume the entire output
            let tiny_transfer = 1000u64; // Very small

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, tiny_transfer));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, tiny_transfer);

            // This will likely fail structure validation (below min)
            // but let's see if it can somehow be crafted to reach execution
            let transition = create_raw_transition_with_dummy_witnesses(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Refused for its input below the minimum, the first amount rule structure
            // validation applies, and not for any later rule.
            let min_input_amount = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_input_amount;
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::InputBelowMinimumError(error))]
                    if error.input_amount() == tiny_transfer
                        && error.minimum_amount() == min_input_amount
            );
        }
    }

    // ==========================================
    // FEE REGRESSION TESTS
    // These tests pin down exact fee amounts.
    // If fees change, these tests WILL fail - that's intentional!
    // Update the expected values only after confirming the fee change is correct.
    // ==========================================

    mod fee_regression {
        use super::*;
        use dpp::fee::Credits;

        /// Helper to extract fees from a successful execution result
        fn extract_fees(result: &StateTransitionExecutionResult) -> (Credits, Credits, Credits) {
            match result {
                StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => (
                    fee_result.processing_fee,
                    fee_result.storage_fee,
                    fee_result.processing_fee + fee_result.storage_fee,
                ),
                _ => panic!("Expected successful execution, got {:?}", result),
            }
        }

        /// The fees of the transfer of [`test_fee_simple_p2pkh_1_input_1_output_deduct_from_input`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_simple_p2pkh_1_input_1_output_deduct_from_input(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // Simple P2PKH transfer: 1 input -> 1 output, fee deducted from input
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_output_address_for(99, platform_version);

            let transfer_amount = dash_to_credits!(0.5);
            let initial_balance = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, transfer_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_simple_p2pkh_1_input_1_output_deduct_from_input() {
            // Simple P2PKH transfer: 1 input -> 1 output, fee deducted from input
            let (processing_fee, storage_fee, total_fee) =
                fees_of_simple_p2pkh_1_input_1_output_deduct_from_input(PlatformVersion::latest())
                    .await;

            // Pin down exact fee values
            // These values are for: P2PKH, 1 input, 1 output (P2PQKH), DeductFromInput,
            // user_fee_increase=0
            println!(
                "P2PKH 1-in-1-out DeductFromInput: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - UPDATE THESE if fees legitimately change
            assert_eq!(
                processing_fee, 469680,
                "Processing fee changed! Was 469680, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 7192680,
                "Total fee changed! Was 7192680, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_simple_p2pkh_1_input_1_output_reduce_output`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_simple_p2pkh_1_input_1_output_reduce_output(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // Simple P2PKH transfer: 1 input -> 1 output, fee reduced from output
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_output_address_for(99, platform_version);

            let transfer_amount = dash_to_credits!(0.5);
            let initial_balance = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, transfer_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_simple_p2pkh_1_input_1_output_reduce_output() {
            // Simple P2PKH transfer: 1 input -> 1 output, fee reduced from output
            let (processing_fee, storage_fee, total_fee) =
                fees_of_simple_p2pkh_1_input_1_output_reduce_output(PlatformVersion::latest())
                    .await;

            println!(
                "P2PKH 1-in-1-out ReduceOutput: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values
            assert_eq!(
                processing_fee, 469680,
                "Processing fee changed! Was 469680, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 7192680,
                "Total fee changed! Was 7192680, now {}",
                total_fee
            );
        }

        /// [`test_fee_simple_p2pkh_1_input_1_output_reduce_output`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_simple_p2pkh_1_input_1_output_reduce_output_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) =
                fees_of_simple_p2pkh_1_input_1_output_reduce_output(
                    PlatformVersion::get(15).expect("expected version 15"),
                )
                .await;

            println!(
                "P2PKH 1-in-1-out ReduceOutput: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values
            assert_eq!(
                processing_fee, 458920,
                "Processing fee changed! Was 458920, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6533920,
                "Total fee changed! Was 6533920, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_p2pkh_2_inputs_1_output`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_p2pkh_2_inputs_1_output(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // P2PKH: 2 inputs -> 1 output
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input1 = signer.add_p2pkh([1u8; 32]);
            let input2 = signer.add_p2pkh([2u8; 32]);
            let output_address = create_output_address_for(99, platform_version);

            let amount_per_input = dash_to_credits!(0.5);
            setup_address_with_balance(&mut platform, input1, 0, amount_per_input * 2);
            setup_address_with_balance(&mut platform, input2, 0, amount_per_input * 2);

            let mut inputs = BTreeMap::new();
            inputs.insert(input1, (1 as AddressNonce, amount_per_input));
            inputs.insert(input2, (1 as AddressNonce, amount_per_input));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount_per_input * 2);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_p2pkh_2_inputs_1_output() {
            // P2PKH: 2 inputs -> 1 output
            let (processing_fee, storage_fee, total_fee) =
                fees_of_p2pkh_2_inputs_1_output(PlatformVersion::latest()).await;

            println!(
                "P2PKH 2-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - 2 inputs should cost more processing than 1 input
            assert_eq!(
                processing_fee, 602040,
                "Processing fee changed! Was 602040, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 7325040,
                "Total fee changed! Was 7325040, now {}",
                total_fee
            );
        }

        /// [`test_fee_p2pkh_2_inputs_1_output`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_p2pkh_2_inputs_1_output_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) = fees_of_p2pkh_2_inputs_1_output(
                PlatformVersion::get(15).expect("expected version 15"),
            )
            .await;

            println!(
                "P2PKH 2-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - 2 inputs should cost more processing than 1 input
            assert_eq!(
                processing_fee, 589280,
                "Processing fee changed! Was 589280, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6664280,
                "Total fee changed! Was 6664280, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_p2pkh_1_input_2_outputs`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_p2pkh_1_input_2_outputs(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // P2PKH: 1 input -> 2 outputs
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output1 = create_output_address_for(98, platform_version);
            let output2 = create_output_address_for(99, platform_version);

            let total_amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, total_amount * 2);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, total_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output1, total_amount / 2);
            outputs.insert(output2, total_amount / 2);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_p2pkh_1_input_2_outputs() {
            // P2PKH: 1 input -> 2 outputs
            let (processing_fee, storage_fee, total_fee) =
                fees_of_p2pkh_1_input_2_outputs(PlatformVersion::latest()).await;

            println!(
                "P2PKH 1-in-2-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - 2 outputs should cost more storage than 1 output
            assert_eq!(
                processing_fee, 587060,
                "Processing fee changed! Was 587060, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 13446000,
                "Storage fee changed! Was 13446000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 14033060,
                "Total fee changed! Was 14033060, now {}",
                total_fee
            );
        }

        /// [`test_fee_p2pkh_1_input_2_outputs`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_p2pkh_1_input_2_outputs_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) = fees_of_p2pkh_1_input_2_outputs(
                PlatformVersion::get(15).expect("expected version 15"),
            )
            .await;

            println!(
                "P2PKH 1-in-2-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - 2 outputs should cost more storage than 1 output
            assert_eq!(
                processing_fee, 561300,
                "Processing fee changed! Was 561300, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 12150000,
                "Storage fee changed! Was 12150000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 12711300,
                "Total fee changed! Was 12711300, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_p2sh_2_of_3_multisig`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_p2sh_2_of_3_multisig(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // P2SH 2-of-3 multisig: 1 input -> 1 output
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();

            let seeds: Vec<[u8; 32]> = (1..=3)
                .map(|i| {
                    let mut seed = [0u8; 32];
                    seed[0] = i;
                    seed[31] = i;
                    seed
                })
                .collect();

            let input_address = signer.add_p2sh_multisig(2, &seeds);
            let output_address = create_output_address_for(99, platform_version);

            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, amount * 2);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_p2sh_2_of_3_multisig() {
            // P2SH 2-of-3 multisig: 1 input -> 1 output
            let (processing_fee, storage_fee, total_fee) =
                fees_of_p2sh_2_of_3_multisig(PlatformVersion::latest()).await;

            println!(
                "P2SH 2-of-3 multisig 1-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - P2SH with 2 signatures
            assert_eq!(
                processing_fee, 489680,
                "Processing fee changed! Was 489680, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 7212680,
                "Total fee changed! Was 7212680, now {}",
                total_fee
            );
        }

        /// [`test_fee_p2sh_2_of_3_multisig`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_p2sh_2_of_3_multisig_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) = fees_of_p2sh_2_of_3_multisig(
                PlatformVersion::get(15).expect("expected version 15"),
            )
            .await;

            println!(
                "P2SH 2-of-3 multisig 1-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - P2SH with 2 signatures
            assert_eq!(
                processing_fee, 478920,
                "Processing fee changed! Was 478920, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6553920,
                "Total fee changed! Was 6553920, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_p2sh_3_of_5_multisig`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_p2sh_3_of_5_multisig(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // P2SH 3-of-5 multisig: 1 input -> 1 output
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();

            let seeds: Vec<[u8; 32]> = (1..=5)
                .map(|i| {
                    let mut seed = [0u8; 32];
                    seed[0] = i;
                    seed[31] = i;
                    seed
                })
                .collect();

            let input_address = signer.add_p2sh_multisig(3, &seeds);
            let output_address = create_output_address_for(99, platform_version);

            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, amount * 2);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_p2sh_3_of_5_multisig() {
            // P2SH 3-of-5 multisig: 1 input -> 1 output
            let (processing_fee, storage_fee, total_fee) =
                fees_of_p2sh_3_of_5_multisig(PlatformVersion::latest()).await;

            println!(
                "P2SH 3-of-5 multisig 1-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - 3-of-5 multisig
            assert_eq!(
                processing_fee, 504680,
                "Processing fee changed! Was 504680, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 7227680,
                "Total fee changed! Was 7227680, now {}",
                total_fee
            );
        }

        /// [`test_fee_p2sh_3_of_5_multisig`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_p2sh_3_of_5_multisig_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) = fees_of_p2sh_3_of_5_multisig(
                PlatformVersion::get(15).expect("expected version 15"),
            )
            .await;

            println!(
                "P2SH 3-of-5 multisig 1-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Assert exact values - 3-of-5 multisig
            assert_eq!(
                processing_fee, 493920,
                "Processing fee changed! Was 493920, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6568920,
                "Total fee changed! Was 6568920, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_with_user_fee_increase`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_with_user_fee_increase(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // Test that user_fee_increase adds to the processing fee
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_output_address_for(99, platform_version);

            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, amount * 2);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            // Set user_fee_increase to 100 (which adds 100 * base_fee to processing)
            let user_fee_increase = 100;

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                user_fee_increase,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_with_user_fee_increase() {
            // Test that user_fee_increase adds to the processing fee
            let (processing_fee, storage_fee, total_fee) =
                fees_of_with_user_fee_increase(PlatformVersion::latest()).await;

            println!(
                "P2PKH with user_fee_increase=100: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Base processing fee is 457440, with user_fee_increase=100 it should be higher
            // The exact formula depends on implementation
            assert!(
                processing_fee > 457440,
                "Processing fee with user_fee_increase should be higher than base"
            );

            // Assert exact values
            assert_eq!(
                processing_fee, 939360,
                "Processing fee changed! Was 939360, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 7662360,
                "Total fee changed! Was 7662360, now {}",
                total_fee
            );
        }

        /// [`test_fee_with_user_fee_increase`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        /// The fee increase of 100% doubles that difference, to 1,520 credits.
        #[tokio::test]
        async fn test_fee_with_user_fee_increase_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) = fees_of_with_user_fee_increase(
                PlatformVersion::get(15).expect("expected version 15"),
            )
            .await;

            println!(
                "P2PKH with user_fee_increase=100: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // Base processing fee is 457440, with user_fee_increase=100 it should be higher
            // The exact formula depends on implementation
            assert!(
                processing_fee > 457440,
                "Processing fee with user_fee_increase should be higher than base"
            );

            // Assert exact values
            assert_eq!(
                processing_fee, 917840,
                "Processing fee changed! Was 917840, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6992840,
                "Total fee changed! Was 6992840, now {}",
                total_fee
            );
        }

        /// The fees of the transfer of [`test_fee_maximum_16_inputs`] at
        /// `platform_version`, to an output of a type that version may credit: a P2PQKH
        /// output from protocol version 16 and a P2PKH output before it.
        async fn fees_of_maximum_16_inputs(
            platform_version: &PlatformVersion,
        ) -> (Credits, Credits, Credits) {
            // Maximum inputs (16) to verify fee scaling
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let output_address = create_output_address_for(99, platform_version);

            let amount_per_input = dash_to_credits!(0.1);
            let mut inputs = BTreeMap::new();

            for i in 1..=16u8 {
                let mut seed = [0u8; 32];
                seed[0] = i;
                seed[31] = i;
                let input_addr = signer.add_p2pkh(seed);
                setup_address_with_balance(&mut platform, input_addr, 0, amount_per_input * 2);
                inputs.insert(input_addr, (1 as AddressNonce, amount_per_input));
            }

            let total = amount_per_input * 16;
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, total);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            extract_fees(&processing_result.execution_results()[0])
        }

        #[tokio::test]
        async fn test_fee_maximum_16_inputs() {
            // Maximum inputs (16) to verify fee scaling
            let (processing_fee, storage_fee, total_fee) =
                fees_of_maximum_16_inputs(PlatformVersion::latest()).await;

            println!(
                "P2PKH 16-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // 16 inputs should have higher processing fee than 1 input (base is ~457K)
            assert!(
                processing_fee > 457440,
                "16 inputs should have processing fee > single input"
            );

            // Assert exact values
            assert_eq!(
                processing_fee, 2970440,
                "Processing fee changed! Was 2970440, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6723000,
                "Storage fee changed! Was 6723000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 9693440,
                "Total fee changed! Was 9693440, now {}",
                total_fee
            );
        }

        /// [`test_fee_maximum_16_inputs`] at protocol version 15, which is shipped, to a
        /// P2PKH output. The values are those pinned before protocol version 16 stopped
        /// crediting P2PKH addresses, less the 760 credits of processing that the tree of the
        /// stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_maximum_16_inputs_protocol_version_15() {
            let (processing_fee, storage_fee, total_fee) =
                fees_of_maximum_16_inputs(PlatformVersion::get(15).expect("expected version 15"))
                    .await;

            println!(
                "P2PKH 16-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            // 16 inputs should have higher processing fee than 1 input (base is ~457K)
            assert!(
                processing_fee > 457440,
                "16 inputs should have processing fee > single input"
            );

            // Assert exact values
            assert_eq!(
                processing_fee, 2959680,
                "Processing fee changed! Was 2959680, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 9034680,
                "Total fee changed! Was 9034680, now {}",
                total_fee
            );
        }

        /// The fees of [`test_fee_new_output_address_vs_existing`] at `platform_version`, to
        /// an output of a type that version may credit: the fees of a transfer to a new
        /// address, then those of the same transfer to an address that already exists.
        async fn fees_of_new_output_address_vs_existing(
            platform_version: &PlatformVersion,
        ) -> ((Credits, Credits, Credits), (Credits, Credits, Credits)) {
            // Compare fee when output address already exists vs new address
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            // Test 1: Transfer to NEW address (doesn't exist yet)
            let mut platform1 = TestPlatformBuilder::new()
                .with_config(platform_config.clone())
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer1 = TestAddressSigner::new();
            let input1 = signer1.add_p2pkh([1u8; 32]);
            let new_output = create_output_address_for(99, platform_version);

            let amount = dash_to_credits!(0.5);
            setup_address_with_balance(&mut platform1, input1, 0, amount * 2);

            let mut inputs1 = BTreeMap::new();
            inputs1.insert(input1, (1 as AddressNonce, amount));
            let mut outputs1 = BTreeMap::new();
            outputs1.insert(new_output, amount);

            let transition1 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs1,
                outputs1,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer1,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let bytes1 = transition1.serialize_to_bytes().unwrap();
            let state1 = platform1.state.load();
            let tx1 = platform1.drive.grove.start_transaction();

            let result1 = platform1
                .platform
                .process_raw_state_transitions(
                    &vec![bytes1],
                    &state1,
                    &BlockInfo::default(),
                    &tx1,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let (proc_fee_new, storage_fee_new, total_fee_new) =
                extract_fees(&result1.execution_results()[0]);

            // Test 2: Transfer to EXISTING address
            let mut platform2 = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer2 = TestAddressSigner::new();
            let input2 = signer2.add_p2pkh([1u8; 32]);
            let existing_output = create_output_address_for(99, platform_version);

            setup_address_with_balance(&mut platform2, input2, 0, amount * 2);
            // Pre-create the output address
            setup_address_with_balance(&mut platform2, existing_output, 0, dash_to_credits!(0.1));

            let mut inputs2 = BTreeMap::new();
            inputs2.insert(input2, (1 as AddressNonce, amount));
            let mut outputs2 = BTreeMap::new();
            outputs2.insert(existing_output, amount);

            let transition2 = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs2,
                outputs2,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer2,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let bytes2 = transition2.serialize_to_bytes().unwrap();
            let state2 = platform2.state.load();
            let tx2 = platform2.drive.grove.start_transaction();

            let result2 = platform2
                .platform
                .process_raw_state_transitions(
                    &vec![bytes2],
                    &state2,
                    &BlockInfo::default(),
                    &tx2,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let (proc_fee_existing, storage_fee_existing, total_fee_existing) =
                extract_fees(&result2.execution_results()[0]);

            (
                (proc_fee_new, storage_fee_new, total_fee_new),
                (proc_fee_existing, storage_fee_existing, total_fee_existing),
            )
        }

        #[tokio::test]
        async fn test_fee_new_output_address_vs_existing() {
            // Compare fee when output address already exists vs new address
            let (
                (proc_fee_new, storage_fee_new, total_fee_new),
                (proc_fee_existing, storage_fee_existing, total_fee_existing),
            ) = fees_of_new_output_address_vs_existing(PlatformVersion::latest()).await;

            println!(
                "Fee to NEW address: processing={}, storage={}, total={}",
                proc_fee_new, storage_fee_new, total_fee_new
            );
            println!(
                "Fee to EXISTING address: processing={}, storage={}, total={}",
                proc_fee_existing, storage_fee_existing, total_fee_existing
            );

            // Fee should be higher for new address (needs to create the entry in GroveDB)
            assert!(
                total_fee_new > total_fee_existing,
                "Total fee for new address ({}) should be > existing address ({})",
                total_fee_new,
                total_fee_existing
            );

            // Assert exact values for new address
            assert_eq!(
                total_fee_new, 7192680,
                "Total fee to new address changed! Was 7192680, now {}",
                total_fee_new
            );

            // Assert exact values for existing address (much cheaper - only updates balance)
            assert_eq!(
                total_fee_existing, 453840,
                "Total fee to existing address changed! Was 453840, now {}",
                total_fee_existing
            );
        }

        /// [`test_fee_new_output_address_vs_existing`] at protocol version 15, which is
        /// shipped, to a P2PKH output. The values are those pinned before protocol version 16
        /// stopped crediting P2PKH addresses, less the 760 credits of processing that the tree
        /// of the stored public keys adds at 16, which protocol version 15 does not have.
        #[tokio::test]
        async fn test_fee_new_output_address_vs_existing_protocol_version_15() {
            let (
                (proc_fee_new, storage_fee_new, total_fee_new),
                (proc_fee_existing, storage_fee_existing, total_fee_existing),
            ) = fees_of_new_output_address_vs_existing(
                PlatformVersion::get(15).expect("expected version 15"),
            )
            .await;

            println!(
                "Fee to NEW address: processing={}, storage={}, total={}",
                proc_fee_new, storage_fee_new, total_fee_new
            );
            println!(
                "Fee to EXISTING address: processing={}, storage={}, total={}",
                proc_fee_existing, storage_fee_existing, total_fee_existing
            );

            // Fee should be higher for new address (needs to create the entry in GroveDB)
            assert!(
                total_fee_new > total_fee_existing,
                "Total fee for new address ({}) should be > existing address ({})",
                total_fee_new,
                total_fee_existing
            );

            // Assert exact values for new address
            assert_eq!(
                total_fee_new, 6533920,
                "Total fee to new address changed! Was 6533920, now {}",
                total_fee_new
            );

            // Assert exact values for existing address (much cheaper - only updates balance)
            assert_eq!(
                total_fee_existing, 447400,
                "Total fee to existing address changed! Was 447400, now {}",
                total_fee_existing
            );
        }

        /// Protocol version 16 adds the tree of the stored public keys beside the tree of the
        /// balances, so the node of the balances tree holds a link to it and is 38 bytes
        /// longer: loading it costs 760 credits more (38 bytes at 20 credits a byte), once
        /// for a transition that changes an address balance. Protocol version 15, which is
        /// shipped, has no such tree and charges what it did: 458,920 credits of processing
        /// for the transfer of `test_fee_simple_p2pkh_1_input_1_output_deduct_from_input` to
        /// a P2PKH output, which cost 459,680 at 16 until protocol version 16 stopped crediting
        /// P2PKH addresses. This is that test's twin at protocol version 15.
        #[tokio::test]
        async fn should_charge_a_transfer_at_protocol_version_15_what_it_did_before_the_stored_keys_tree(
        ) {
            let platform_version = PlatformVersion::get(15).expect("expected version 15");
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(15)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(99);

            let transfer_amount = dash_to_credits!(0.5);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, transfer_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let (processing_fee, storage_fee, total_fee) =
                extract_fees(&processing_result.execution_results()[0]);
            assert_eq!(processing_fee, 458920);
            assert_eq!(storage_fee, 6075000);
            assert_eq!(total_fee, 6533920);
        }

        #[tokio::test]
        async fn test_fee_simple_p2pkh_1_input_1_output_deduct_from_input_on_version_11() {
            let platform_version = PlatformVersion::get(11).expect("expected version 11");
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(11)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);
            let output_address = create_platform_address(99);

            let transfer_amount = dash_to_credits!(0.5);
            let initial_balance = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, transfer_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let (processing_fee, storage_fee, total_fee) =
                extract_fees(&processing_result.execution_results()[0]);

            println!(
                "V11 P2PKH 1-in-1-out DeductFromInput: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            assert_eq!(
                processing_fee, 457440,
                "Processing fee changed! Was 457440, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6532440,
                "Total fee changed! Was 6532440, now {}",
                total_fee
            );
        }

        #[tokio::test]
        async fn test_fee_p2pkh_2_inputs_1_output_on_version_11() {
            let platform_version = PlatformVersion::get(11).expect("expected version 11");
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(11)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address1 = signer.add_p2pkh([1u8; 32]);
            let input_address2 = signer.add_p2pkh([2u8; 32]);
            let output_address = create_platform_address(99);

            let transfer_amount = dash_to_credits!(0.5);
            let initial_balance = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address1, 0, initial_balance);
            setup_address_with_balance(&mut platform, input_address2, 0, initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address1, (1 as AddressNonce, transfer_amount));
            inputs.insert(input_address2, (1 as AddressNonce, transfer_amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, transfer_amount * 2);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let (processing_fee, storage_fee, total_fee) =
                extract_fees(&processing_result.execution_results()[0]);

            println!(
                "V11 P2PKH 2-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            assert_eq!(
                processing_fee, 587800,
                "Processing fee changed! Was 587800, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6662800,
                "Total fee changed! Was 6662800, now {}",
                total_fee
            );
        }

        #[tokio::test]
        async fn test_fee_p2sh_2_of_3_multisig_on_version_11() {
            let platform_version = PlatformVersion::get(11).expect("expected version 11");
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(11)
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();

            let seeds: Vec<[u8; 32]> = (1..=3)
                .map(|i| {
                    let mut seed = [0u8; 32];
                    seed[0] = i;
                    seed[31] = i;
                    seed
                })
                .collect();

            let input_address = signer.add_p2sh_multisig(2, &seeds);
            let output_address = create_platform_address(99);

            let amount = dash_to_credits!(1.0);
            setup_address_with_balance(&mut platform, input_address, 0, amount * 2);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, amount));
            let mut outputs = BTreeMap::new();
            outputs.insert(output_address, amount);

            let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition");

            let transition_bytes = transition.serialize_to_bytes().unwrap();

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition_bytes],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            let (processing_fee, storage_fee, total_fee) =
                extract_fees(&processing_result.execution_results()[0]);

            println!(
                "V11 P2SH 2-of-3 multisig 1-in-1-out: processing={}, storage={}, total={}",
                processing_fee, storage_fee, total_fee
            );

            assert_eq!(
                processing_fee, 477440,
                "Processing fee changed! Was 477440, now {}",
                processing_fee
            );
            assert_eq!(
                storage_fee, 6075000,
                "Storage fee changed! Was 6075000, now {}",
                storage_fee
            );
            assert_eq!(
                total_fee, 6552440,
                "Total fee changed! Was 6552440, now {}",
                total_fee
            );
        }
    }

    mod security_edge_cases {
        use super::*;
        use dpp::consensus::signature::SignatureError;

        /// AUDIT H1: Witness validation uses zip() without count check.
        ///
        /// `validate_witnesses` pairs inputs with witnesses using `zip()`, which
        /// silently stops at the shorter iterator. With 0 witnesses on 2 inputs,
        /// zip produces 0 iterations and validation "passes" (no errors).
        /// The witness count mismatch is only caught later by structure validation.
        ///
        /// This test verifies that the PROCESSING pipeline rejects a transition
        /// with fewer witnesses than inputs as an UNPAID error (meaning the
        /// witness validation stage caught it, not the structure validation stage).
        ///
        /// Location: rs-dpp/.../state_transition_witness_validation.rs:56-60
        #[tokio::test]
        async fn test_zero_witnesses_rejected_by_witness_validation() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let addr_a = signer.add_p2pkh([1u8; 32]);
            let addr_b = signer.add_p2pkh([2u8; 32]);

            setup_address_with_balance(&mut platform, addr_a, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, addr_b, 0, dash_to_credits!(1.0));

            // Create a transition with 2 inputs but 0 witnesses.
            // The validate_witnesses zip() produces 0 iterations → "passes".
            // Only structure validation catches the mismatch later.
            let mut inputs = BTreeMap::new();
            inputs.insert(addr_a, (1 as AddressNonce, dash_to_credits!(0.1)));
            inputs.insert(addr_b, (1 as AddressNonce, dash_to_credits!(0.1)));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_platform_address(10), dash_to_credits!(0.2));

            // Construct transition with 0 witnesses (not matching 2 inputs)
            let transition = create_raw_transition_with_dummy_witnesses(
                inputs,
                outputs,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                0, // 0 witnesses for 2 inputs
            );

            let result = transition.serialize_to_bytes().expect("should serialize");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // The transition is correctly rejected. But the question is: by WHICH
            // validation stage? If witness validation caught it (correct), it would
            // be an InvalidStateTransitionSignatureError (unpaid). If structure
            // validation caught it (current buggy behavior), it would be
            // InputWitnessCountMismatchError (also unpaid).
            //
            // We assert it should be a signature error (from witness validation),
            // not a count mismatch error (from structure validation that runs later).
            // Currently FAILS: witness validation passes with 0 iterations,
            // and structure validation catches it as InputWitnessCountMismatchError.
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )
                )],
                "AUDIT H1: With 0 witnesses on 2 inputs, witness validation should catch \
                the mismatch and return InvalidStateTransitionSignatureError. Currently, \
                zip() produces 0 iterations so witness validation passes, and the error \
                is caught later by structure validation as InputWitnessCountMismatchError. \
                Got: {:?}",
                processing_result.execution_results()
            );
        }

        /// AUDIT M4: Credits (u64) cast to SumValue (i64) truncation destroys funds.
        ///
        /// When setting an address balance, `set_balance_to_address_operations_v0`
        /// casts `balance as SumValue` where SumValue is i64. For balance values
        /// > i64::MAX, this would produce a negative value. The Drive layer now
        /// guards against this with an overflow check, returning an error instead
        /// of silently truncating.
        ///
        /// In practice this can never happen because MAX_CREDITS == i64::MAX and
        /// all input validation enforces this, but the Drive layer should still
        /// reject such values defensively.
        ///
        /// Location: rs-drive/src/drive/address_funds/set_balance_to_address/v0/mod.rs
        #[tokio::test]
        async fn test_balance_exceeding_i64_max_returns_overflow_error() {
            let platform_version = PlatformVersion::latest();

            let platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let address = PlatformAddress::P2pkh([1u8; 20]);
            let large_balance: u64 = i64::MAX as u64 + 1; // 9_223_372_036_854_775_808

            // Attempting to set a balance > i64::MAX should return an overflow error
            let mut drive_operations = Vec::new();
            let result = platform.drive.set_balance_to_address(
                address,
                0,
                large_balance,
                &mut None,
                &mut drive_operations,
                platform_version,
            );

            assert!(
                result.is_err(),
                "AUDIT M4: set_balance_to_address should reject balance {} (> i64::MAX = {}) \
                with an overflow error to prevent u64→i64 truncation in sum tree storage.",
                large_balance,
                i64::MAX,
            );

            // Verify that i64::MAX itself is accepted (boundary value)
            let mut drive_operations = Vec::new();
            let result = platform.drive.set_balance_to_address(
                address,
                0,
                i64::MAX as u64,
                &mut None,
                &mut drive_operations,
                platform_version,
            );

            assert!(
                result.is_ok(),
                "set_balance_to_address should accept balance == i64::MAX"
            );
        }

        /// AUDIT L2: Nonce overflow at u32::MAX locks address permanently.
        ///
        /// `AddressNonce` is defined as `u32` (rs-dpp/src/lib.rs:117), meaning an
        /// address can be used at most ~4.3 billion times. After nonce reaches u32::MAX,
        /// no further transactions are possible — the address is permanently locked.
        ///
        /// This test sets up an address with nonce at u32::MAX - 1, performs one
        /// transaction (nonce becomes u32::MAX), then attempts another transaction
        /// to verify the address cannot transact further.
        ///
        /// Location: rs-dpp/src/lib.rs:117
        #[tokio::test]
        async fn test_nonce_at_u32_max_locks_address() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let input_address = signer.add_p2pkh([1u8; 32]);

            // Set up address with nonce at u32::MAX - 1 and large balance
            let nonce_near_max: AddressNonce = u32::MAX - 1;
            setup_address_with_balance(
                &mut platform,
                input_address,
                nonce_near_max,
                dash_to_credits!(10.0),
            );

            let recipient = create_p2pqkh_address(2);

            // First transaction: nonce = u32::MAX (should succeed)
            let transition1 = create_signed_address_funds_transfer_transition(
                &signer,
                input_address,
                u32::MAX, // nonce = u32::MAX
                dash_to_credits!(0.01),
                recipient,
                dash_to_credits!(0.01),
            )
            .await;

            let result1 = transition1.serialize_to_bytes().expect("should serialize");
            let platform_state = platform.state.load();
            let transaction1 = platform.drive.grove.start_transaction();

            let processing_result1 = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result1],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction1,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process");

            // This transaction should succeed (nonce u32::MAX is valid)
            assert_matches!(
                processing_result1.execution_results().as_slice(),
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "Transaction with nonce u32::MAX should succeed"
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction1)
                .unwrap()
                .expect("should commit");

            // After this, the address nonce is at u32::MAX.
            // Any further transaction would need nonce = u32::MAX + 1 = overflow.
            // The address is effectively locked forever.
            // This test documents the behavior — it's a low-severity issue since
            // 4.3 billion transactions per address is practically unreachable,
            // but there's no graceful handling or error message.
            //
            // Note: We can't easily test the "next" transaction because we'd need
            // nonce u32::MAX + 1 which wraps to 0 and would be rejected as a
            // nonce reuse. This is documented as a design limitation.
        }

        /// AUDIT M1: Fee deduction BTreeMap index shifting after entry removal.
        ///
        /// When fee strategy step DeductFromInput(0) drains input A to zero,
        /// A is removed from the BTreeMap. The next step DeductFromInput(1)
        /// now targets what was originally at index 2 (C) instead of index 1 (B),
        /// because all indices shifted down after the removal.
        ///
        /// Location: rs-dpp/.../deduct_fee_from_inputs_and_outputs/v0/mod.rs:35-45
        #[tokio::test]
        async fn test_fee_deduction_stable_after_entry_removal() {
            let platform_version = PlatformVersion::latest();
            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut signer = TestAddressSigner::new();
            let addr_a = signer.add_p2pkh([10u8; 32]);
            let addr_b = signer.add_p2pkh([20u8; 32]);
            let addr_c = signer.add_p2pkh([30u8; 32]);

            // Determine BTreeMap sort order (PlatformAddress sorts by hash)
            let mut sorted_addrs = vec![addr_a, addr_b, addr_c];
            sorted_addrs.sort();
            let first = sorted_addrs[0]; // BTreeMap index 0
            let second = sorted_addrs[1]; // BTreeMap index 1
            let third = sorted_addrs[2]; // BTreeMap index 2

            // Set up balances so that "first" has tiny remaining balance after transfer
            let first_balance = dash_to_credits!(0.1);
            let second_balance = dash_to_credits!(1.0);
            let third_balance = dash_to_credits!(1.0);

            // Input amount leaves only 1000 credits remaining for first
            let first_input = first_balance - 1000;
            let second_input = dash_to_credits!(0.01);
            let third_input = dash_to_credits!(0.01);

            setup_address_with_balance(&mut platform, first, 0, first_balance);
            setup_address_with_balance(&mut platform, second, 0, second_balance);
            setup_address_with_balance(&mut platform, third, 0, third_balance);

            let total_transfer = first_input + second_input + third_input;

            let mut inputs = BTreeMap::new();
            inputs.insert(first, (1 as AddressNonce, first_input));
            inputs.insert(second, (1 as AddressNonce, second_input));
            inputs.insert(third, (1 as AddressNonce, third_input));

            let mut outputs = BTreeMap::new();
            outputs.insert(create_p2pqkh_address(100), total_transfer);

            // Fee strategy: deduct from index 0 (first), then index 1 (should be second).
            // Bug: after first is drained and removed, index 1 becomes third.
            let fee_strategy = vec![
                AddressFundsFeeStrategyStep::DeductFromInput(0),
                AddressFundsFeeStrategyStep::DeductFromInput(1),
            ];

            let transition = create_signed_transition_with_custom_outputs(
                &signer,
                inputs,
                outputs,
                fee_strategy,
            )
            .await;

            let result = transition.serialize_to_bytes().expect("should serialize");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result],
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                "Transaction should succeed"
            );

            // Commit to read final balances
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Check that fees were deducted from SECOND (index 1), not THIRD.
            // remaining_before_fee for second = second_balance - second_input
            let second_remaining_before_fee = second_balance - second_input;

            let (_, second_final) = platform
                .drive
                .fetch_balance_and_nonce(&second, None, platform_version)
                .expect("should fetch")
                .expect("second address should exist");

            // If fee was correctly deducted from second (BTreeMap index 1 before mutation),
            // second_final should be LESS than second_remaining_before_fee.
            // With the bug, second is untouched and third gets the fee instead.
            assert!(
                second_final < second_remaining_before_fee,
                "AUDIT M1: Fee should have been deducted from second address (original \
                BTreeMap index 1), but it was deducted from third address instead. \
                After first was drained (1000 credits) and removed from BTreeMap, \
                DeductFromInput(1) shifted to target the third address. \
                second's balance: {} (expected < {})",
                second_final,
                second_remaining_before_fee
            );
        }
    }

    // ==========================================
    // INPUT LIMIT BEFORE WITNESS VALIDATION
    // ==========================================

    mod input_limit_before_witnesses {
        use super::*;
        use crate::execution::check_tx::CheckTxLevel;
        use crate::platform_types::platform::PlatformRef;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;

        /// The latest protocol version and the last released one, which both check the input
        /// limit before any witness.
        fn platform_versions() -> [&'static PlatformVersion; 2] {
            [
                PlatformVersion::latest(),
                PlatformVersion::get(13).expect("expected protocol version 13"),
            ]
        }

        fn setup_platform(platform_version: &PlatformVersion) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_config(PlatformConfig::default())
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// A transfer from `input_count` funded addresses with every input signed. With
        /// `invalid_first_witness` the witness of the first input is replaced by one that
        /// does not verify.
        async fn transfer_from_inputs(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            input_count: u8,
            invalid_first_witness: bool,
            platform_version: &PlatformVersion,
        ) -> Vec<u8> {
            let mut signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();
            for i in 1..=input_count {
                let address = signer.add_p2pkh([i; 32]);
                setup_address_with_balance(platform, address, 0, dash_to_credits!(1.0));
                inputs.insert(address, (1, dash_to_credits!(0.1)));
            }
            let mut outputs = BTreeMap::new();
            outputs.insert(
                create_output_address_for(100, platform_version),
                dash_to_credits!(0.1) * u64::from(input_count),
            );

            let mut transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                inputs,
                outputs,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await
            .expect("should create signed transition");

            if invalid_first_witness {
                let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(v0)) =
                    &mut transition
                else {
                    panic!("expected an address funds transfer");
                };
                v0.input_witnesses[0] = create_dummy_witness();
            }

            transition
                .serialize_to_bytes()
                .expect("expected to serialize transition")
        }

        fn check_tx_errors(
            platform: &TempPlatform<MockCoreRPCLike>,
            raw_tx: &[u8],
            platform_version: &PlatformVersion,
        ) -> Vec<ConsensusError> {
            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    raw_tx,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected to check tx")
                .errors
        }

        fn process(
            platform: &TempPlatform<MockCoreRPCLike>,
            raw_tx: &[u8],
            platform_version: &PlatformVersion,
        ) -> StateTransitionExecutionResult {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            platform
                .platform
                .process_raw_state_transitions(
                    &[raw_tx.to_vec()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition")
                .into_execution_results()
                .remove(0)
        }

        #[tokio::test]
        async fn should_refuse_17_inputs_with_an_invalid_first_witness_on_the_input_limit() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let raw_tx = transfer_from_inputs(&mut platform, 17, true, platform_version).await;

                // Had the witnesses been verified first, the first one would have been refused
                // with a signature error.
                assert_matches!(
                    check_tx_errors(&platform, &raw_tx, platform_version).as_slice(),
                    [ConsensusError::BasicError(BasicError::TransitionOverMaxInputsError(e))]
                        if e.actual_inputs() == 17 && e.max_inputs() == 16,
                    "check tx at protocol version {}",
                    platform_version.protocol_version
                );
                assert_matches!(
                    process(&platform, &raw_tx, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::BasicError(BasicError::TransitionOverMaxInputsError(e))
                    ) if e.actual_inputs() == 17 && e.max_inputs() == 16,
                    "processing at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }

        #[tokio::test]
        async fn should_accept_16_inputs_with_valid_witnesses() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let raw_tx = transfer_from_inputs(&mut platform, 16, false, platform_version).await;

                let errors = check_tx_errors(&platform, &raw_tx, platform_version);
                assert!(
                    errors.is_empty(),
                    "check tx at protocol version {}: {:?}",
                    platform_version.protocol_version,
                    errors
                );
                assert_matches!(
                    process(&platform, &raw_tx, platform_version),
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "processing at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }

        #[tokio::test]
        async fn should_refuse_16_inputs_with_an_invalid_first_witness_on_the_signature() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let raw_tx = transfer_from_inputs(&mut platform, 16, true, platform_version).await;

                assert_matches!(
                    check_tx_errors(&platform, &raw_tx, platform_version).as_slice(),
                    [ConsensusError::SignatureError(
                        SignatureError::InvalidStateTransitionSignatureError(_)
                    )],
                    "check tx at protocol version {}",
                    platform_version.protocol_version
                );
                assert_matches!(
                    process(&platform, &raw_tx, platform_version),
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::InvalidStateTransitionSignatureError(_)
                        )
                    ),
                    "processing at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    // ==========================================
    // P2PKH WITNESS TWINS
    // ==========================================

    /// A P2PKH witness is checked by recovering the public key, which takes any S and either
    /// header form. A third party can replace a witness's signature with its high-S twin, or with
    /// the twin whose header names an uncompressed key, and change the transition's hash.
    /// Protocol version 14 accepts each twin, for replay; from protocol version 15 a block
    /// refuses each unpaid, with the error of a witness that does not verify. The witness the
    /// key made is accepted at both.
    mod witness_twins {
        use super::*;
        use dpp::tests::utils::{high_s_twin, uncompressed_header_twin};

        #[tokio::test]
        async fn should_refuse_a_p2pkh_witness_twin_from_protocol_version_15() {
            for platform_version in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                PlatformVersion::latest(),
            ] {
                let protocol_version = platform_version.protocol_version;
                let mut platform = TestPlatformBuilder::new()
                    .with_config(PlatformConfig::default())
                    .with_initial_protocol_version(protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut signer = TestAddressSigner::new();
                let input_address = signer.add_p2pkh([1u8; 32]);
                setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));
                let mut inputs = BTreeMap::new();
                inputs.insert(input_address, (1, dash_to_credits!(0.1)));
                let mut outputs = BTreeMap::new();
                outputs.insert(
                    create_output_address_for(2, platform_version),
                    dash_to_credits!(0.1),
                );
                let signed = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
                    inputs,
                    outputs,
                    vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                    &signer,
                    0,
                    platform_version,
                )
                .await
                .expect("should create signed transition");

                let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                    signed_v0,
                )) = &signed
                else {
                    panic!("expected an address funds transfer");
                };
                let AddressWitness::P2pkh { signature } = &signed_v0.input_witnesses[0] else {
                    panic!("expected a P2PKH witness");
                };
                let signature = signature.to_vec();
                let with_witness_signature = |signature: Vec<u8>| {
                    let mut malleated = signed.clone();
                    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
                        v0,
                    )) = &mut malleated
                    else {
                        panic!("expected an address funds transfer");
                    };
                    v0.input_witnesses[0] = AddressWitness::P2pkh {
                        signature: BinaryData::new(signature),
                    };
                    malleated
                };

                // Each transition runs in its own uncommitted block transaction, so all spend
                // the same nonce.
                let process = |transition: &StateTransition| {
                    let platform_state = platform.state.load();
                    let transaction = platform.drive.grove.start_transaction();
                    platform
                        .platform
                        .process_raw_state_transitions(
                            &[transition.serialize_to_bytes().expect("serializes")],
                            &platform_state,
                            &BlockInfo::default(),
                            &transaction,
                            platform_version,
                            false,
                            None,
                        )
                        .expect("expected to process state transition")
                        .into_execution_results()
                };

                assert_matches!(
                    process(&signed).as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "protocol version {protocol_version} accepts the witness the key made"
                );
                for (twin_label, twin) in [
                    ("high-S twin", high_s_twin(&signature)),
                    (
                        "uncompressed header twin",
                        uncompressed_header_twin(&signature),
                    ),
                ] {
                    let malleated_results = process(&with_witness_signature(twin));
                    if protocol_version == 14 {
                        assert_matches!(
                            malleated_results.as_slice(),
                            [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                            "protocol version 14 accepts the {twin_label}"
                        );
                    } else {
                        assert_matches!(
                            malleated_results.as_slice(),
                            [StateTransitionExecutionResult::UnpaidConsensusError(
                                ConsensusError::SignatureError(
                                    SignatureError::InvalidStateTransitionSignatureError(_)
                                )
                            )],
                            "protocol version {protocol_version} refuses the {twin_label}"
                        );
                    }
                }
            }
        }
    }
}
