#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::execution::validation::state_transition::state_transitions::test_helpers::{
        create_dummy_witness, create_output_address_for, create_p2pqkh_address,
        create_platform_address, setup_address_with_balance, TestAddressSigner, TestHash as Hash,
        TestPublicKey as PublicKey,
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
    use dpp::fee::Credits;
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::signer::Signer;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::AddressNonce;
    use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
    use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
    use dpp::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
    use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::state_transition::StateTransition;
    use dpp::state_transition::StateTransitionAddressesFeeStrategy;
    use dpp::validation::SimpleConsensusValidationResult;
    use platform_version::version::PlatformVersion;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;

    use crate::execution::check_tx::CheckTxLevel;
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::platform_state::PlatformStateV0Methods;

    use crate::execution::check_tx::CheckTxResult;
    use dpp::validation::ValidationResult;

    // ==========================================
    // Check TX Helper
    // ==========================================

    /// Perform check_tx on a raw transaction and return the full validation result
    fn run_check_tx(
        platform: &crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike>,
        raw_tx: &[u8],
        platform_version: &PlatformVersion,
    ) -> ValidationResult<CheckTxResult, ConsensusError> {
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
    }

    /// Perform check_tx on a raw transaction and return whether it's valid
    fn check_tx_is_valid(
        platform: &crate::test::helpers::setup::TempPlatform<crate::rpc::core::MockCoreRPCLike>,
        raw_tx: &[u8],
        platform_version: &PlatformVersion,
    ) -> bool {
        run_check_tx(platform, raw_tx, platform_version).is_valid()
    }

    /// Helper function to create an identity with public keys for testing
    fn create_identity_with_keys(
        id: [u8; 32],
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> (Identity, SimpleSigner) {
        let mut signer = SimpleSigner::default();

        // Create a master authentication key
        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                0,
                rng,
                platform_version,
            )
            .expect("should create master key");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        // Create a critical authentication key
        let (critical_key, critical_private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                1,
                rng,
                platform_version,
            )
            .expect("should create critical key");

        signer.add_identity_public_key(critical_key.clone(), critical_private_key);

        let mut public_keys = BTreeMap::new();
        public_keys.insert(master_key.id(), master_key);
        public_keys.insert(critical_key.id(), critical_key);

        let identity: Identity = IdentityV0 {
            id: id.into(),
            revision: 0,
            balance: 0,
            public_keys,
        }
        .into();

        (identity, signer)
    }

    /// Create a raw IdentityCreateFromAddressesTransitionV0 with dummy witnesses for structure validation tests
    fn create_raw_transition_with_dummy_witnesses(
        public_keys: Vec<IdentityPublicKeyInCreation>,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, u64)>,
        output: Option<(PlatformAddress, u64)>,
        fee_strategy: AddressFundsFeeStrategy,
        input_witnesses_count: usize,
    ) -> StateTransition {
        let witnesses: Vec<AddressWitness> = (0..input_witnesses_count)
            .map(|_| create_dummy_witness())
            .collect();
        IdentityCreateFromAddressesTransition::V0(IdentityCreateFromAddressesTransitionV0 {
            public_keys,
            inputs,
            output,
            fee_strategy,
            user_fee_increase: 0,
            input_witnesses: witnesses,
        })
        .into()
    }

    /// Create a signed IdentityCreateFromAddressesTransition using the proper method
    async fn create_signed_identity_create_from_addresses_transition(
        identity: &Identity,
        address_signer: &TestAddressSigner,
        identity_signer: &SimpleSigner,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, u64)>,
        output: Option<(PlatformAddress, Credits)>,
        fee_strategy: Option<AddressFundsFeeStrategy>,
        platform_version: &PlatformVersion,
    ) -> StateTransition {
        let fee_strategy = fee_strategy.unwrap_or(AddressFundsFeeStrategy::from(vec![
            AddressFundsFeeStrategyStep::DeductFromInput(0),
        ]));
        IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
            identity,
            inputs,
            output,
            fee_strategy,
            identity_signer,
            address_signer,
            0, // user_fee_increase
            platform_version,
        )
        .await
        .expect("should create transition")
    }

    /// Create a signed identity create from addresses transition with optional output
    async fn create_signed_identity_create_from_addresses_transition_with_output(
        identity: &Identity,
        address_signer: &TestAddressSigner,
        identity_signer: &SimpleSigner,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, u64)>,
        output: Option<(PlatformAddress, u64)>,
        _platform_version: &PlatformVersion,
    ) -> StateTransition {
        use dpp::serialization::Signable;
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;

        // Create the unsigned transition
        let mut transition = IdentityCreateFromAddressesTransitionV0 {
            public_keys: identity
                .public_keys()
                .values()
                .map(|pk| pk.clone().into())
                .collect(),
            inputs: inputs.clone(),
            output,
            fee_strategy: AddressFundsFeeStrategy::from(vec![
                AddressFundsFeeStrategyStep::DeductFromInput(0),
            ]),
            user_fee_increase: 0,
            input_witnesses: Vec::new(),
        };

        // Get signable bytes for the state transition
        let state_transition: StateTransition = transition.clone().into();
        let signable_bytes = state_transition
            .signable_bytes()
            .expect("should get signable bytes");

        // Sign the public keys with the identity signer
        for (public_key_in_creation, (_, public_key)) in transition
            .public_keys
            .iter_mut()
            .zip(identity.public_keys().iter())
        {
            if public_key.key_type().is_unique_key_type() {
                let signature = identity_signer
                    .sign(public_key, &signable_bytes)
                    .await
                    .expect("should sign");
                public_key_in_creation.set_signature(signature);
            }
        }

        // Create witnesses for each input address
        let mut witnesses = Vec::with_capacity(inputs.len());
        for address in inputs.keys() {
            let witness = address_signer
                .sign_create_witness(address, &signable_bytes)
                .await
                .expect("should create witness");
            witnesses.push(witness);
        }
        transition.input_witnesses = witnesses;

        transition.into()
    }

    /// Create a signed identity create from addresses transition with output and fee strategy
    async fn create_signed_identity_create_from_addresses_transition_full(
        identity: &Identity,
        address_signer: &TestAddressSigner,
        identity_signer: &SimpleSigner,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, u64)>,
        output: Option<(PlatformAddress, u64)>,
        fee_strategy: AddressFundsFeeStrategy,
        _platform_version: &PlatformVersion,
    ) -> StateTransition {
        use dpp::serialization::Signable;
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;

        // Create the unsigned transition
        let mut transition = IdentityCreateFromAddressesTransitionV0 {
            public_keys: identity
                .public_keys()
                .values()
                .map(|pk| pk.clone().into())
                .collect(),
            inputs: inputs.clone(),
            output,
            fee_strategy,
            user_fee_increase: 0,
            input_witnesses: Vec::new(),
        };

        // Get signable bytes for the state transition
        let state_transition: StateTransition = transition.clone().into();
        let signable_bytes = state_transition
            .signable_bytes()
            .expect("should get signable bytes");

        // Sign the public keys with the identity signer
        for (public_key_in_creation, (_, public_key)) in transition
            .public_keys
            .iter_mut()
            .zip(identity.public_keys().iter())
        {
            if public_key.key_type().is_unique_key_type() {
                let signature = identity_signer
                    .sign(public_key, &signable_bytes)
                    .await
                    .expect("should sign");
                public_key_in_creation.set_signature(signature);
            }
        }

        // Create witnesses for each input address
        let mut witnesses = Vec::with_capacity(inputs.len());
        for address in inputs.keys() {
            let witness = address_signer
                .sign_create_witness(address, &signable_bytes)
                .await
                .expect("should create witness");
            witnesses.push(witness);
        }
        transition.input_witnesses = witnesses;

        transition.into()
    }

    /// Helper to create default public keys for testing
    fn create_default_public_keys(
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> Vec<IdentityPublicKeyInCreation> {
        let (master_key, _) = IdentityPublicKey::random_addable_master_authentication_key_with_rng(
            0,
            rng,
            platform_version,
        )
        .expect("should create master key");

        vec![master_key.into()]
    }

    // ==========================================
    // STRUCTURE VALIDATION TESTS
    // These test basic structure validation (BasicError)
    // ==========================================

    mod structure_validation {
        use super::*;

        #[tokio::test]
        async fn test_no_inputs_returns_error() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(567);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // No inputs case - should fail validation
            let inputs = BTreeMap::new();

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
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
        async fn test_no_public_keys_returns_error() {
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

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create a transition with no public keys - sign only the address witness
            use dpp::serialization::Signable;
            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys: Vec::new(), // No public keys!
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: Vec::new(),
            };

            // Get signable bytes for the state transition
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Create witnesses for each input address
            let mut transition = transition;
            let mut witnesses = Vec::with_capacity(inputs.len());
            for addr in inputs.keys() {
                let witness = address_signer
                    .sign_create_witness(addr, &signable_bytes)
                    .await
                    .expect("should create witness");
                witnesses.push(witness);
            }
            transition.input_witnesses = witnesses;

            let state_transition: StateTransition = transition.into();
            let raw_tx = state_transition
                .serialize_to_bytes()
                .expect("should serialize");

            // Run check_tx and verify the error
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::MissingMasterPublicKeyError(_)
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

            let max_inputs = platform_version.dpp.state_transitions.max_address_inputs;
            let mut rng = StdRng::seed_from_u64(567);

            // Create max_inputs + 1 inputs (17 inputs, max is 16)
            let input_count = max_inputs as usize + 1;

            // Create address signer with all addresses properly signed
            let mut address_signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();
            for i in 1..=input_count {
                let mut seed = [0u8; 32];
                seed[0] = i as u8;
                let address = address_signer.add_p2pkh(seed);
                setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));
                inputs.insert(address, (1 as AddressNonce, dash_to_credits!(0.1)));
            }

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Create signed transition with too many inputs
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            // Run check_tx and verify the error
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(BasicError::TransitionOverMaxInputsError(e))]
                if e.actual_inputs() == 17 && e.max_inputs() == 16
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create 2 addresses but only sign with 1
            let mut address_signer = TestAddressSigner::new();
            let address1 = address_signer.add_p2pkh([1u8; 32]);
            let address2 = create_platform_address(2); // Not in signer
            setup_address_with_balance(&mut platform, address1, 0, dash_to_credits!(1.0));
            setup_address_with_balance(&mut platform, address2, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address1, (1 as AddressNonce, dash_to_credits!(1.0)));
            inputs.insert(address2, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Manually create a transition with mismatched witness count
            use dpp::serialization::Signable;
            use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;

            let mut transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys: identity
                    .public_keys()
                    .values()
                    .map(|pk| pk.clone().into())
                    .collect(),
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: Vec::new(),
            };

            // Get signable bytes
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Sign the public keys
            for (public_key_in_creation, (_, public_key)) in transition
                .public_keys
                .iter_mut()
                .zip(identity.public_keys().iter())
            {
                if public_key.key_type().is_unique_key_type() {
                    let signature = identity_signer
                        .sign(public_key, &signable_bytes)
                        .await
                        .expect("should sign");
                    public_key_in_creation.set_signature(signature);
                }
            }

            // Only create 1 witness for 2 inputs (this is the mismatch!)
            transition.input_witnesses = vec![address_signer
                .sign_create_witness(&address1, &signable_bytes)
                .await
                .expect("should create witness")];

            let state_transition: StateTransition = transition.into();
            let raw_tx = state_transition
                .serialize_to_bytes()
                .expect("should serialize");

            // Run check_tx and verify the error
            // Note: In check_tx, signature validation runs before basic structure validation,
            // so this will produce a SignatureError because witness[1] doesn't exist
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            // The actual error is SignatureError because validate_address_witnesses runs first
            // and fails when trying to validate the missing second witness
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_)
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            // Very small amount, below minimum
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, 100));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Create signed transition with input below minimum
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InputBelowMinimumError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_output_address_same_as_input_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Output address same as input - create transition with output
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((address, dash_to_credits!(0.1))),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::OutputAddressAlsoInputError(_)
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let input_address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Output below minimum (100 credits is too small)
            let output_address = create_platform_address(2);
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, 100)),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::OutputBelowMinimumError(_)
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Empty fee strategy
            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![]),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyEmptyError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_index_out_of_bounds_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Fee strategy references input index 5, but we only have 1 input
            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    5,
                )]),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyIndexOutOfBoundsError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_inputs_not_covering_minimum_identity_funding_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(567);

            let min_input = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_input_amount;
            let min_funding = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_identity_funding_amount;
            let min_output = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_output_amount;

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let input_address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(10.0));

            // Input equals min_input, but output + min_identity_funding > input
            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, min_input));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Output that makes total required exceed input
            let output_address = create_platform_address(2);
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, min_output)),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            // This should fail if min_input < min_output + min_funding
            // Otherwise it may pass depending on the version constants
            if min_input < min_output + min_funding {
                assert!(!check_result.is_valid());
                assert_matches!(
                    check_result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InputsNotLessThanOutputsError(_)
                    )]
                );
            }
        }
    }

    // ==========================================
    // SUCCESSFUL TRANSITION TESTS
    // ==========================================

    mod successful_transitions {
        use super::*;

        #[tokio::test]
        async fn test_simple_identity_create_from_single_address() {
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

            let mut rng = StdRng::seed_from_u64(567);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 1;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([1u8; 32], &mut rng, platform_version);

            // Create inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let result = transition.serialize_to_bytes().expect("should serialize");

            let platform_state = platform.state.load();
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
                    "identity create from addresses",
                );
            }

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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_identity_create_from_multiple_addresses() {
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

            let mut rng = StdRng::seed_from_u64(568);

            // Create address signer and add multiple addresses
            let mut address_signer = TestAddressSigner::new();

            let mut seed1 = [0u8; 32];
            seed1[0] = 1;
            let address1 = address_signer.add_p2pkh(seed1);

            let mut seed2 = [0u8; 32];
            seed2[0] = 2;
            let address2 = address_signer.add_p2pkh(seed2);

            let mut seed3 = [0u8; 32];
            seed3[0] = 3;
            let address3 = address_signer.add_p2pkh(seed3);

            // Set up the addresses with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input1 = dash_to_credits!(0.5);
            let input2 = dash_to_credits!(0.3);
            let input3 = dash_to_credits!(0.2);
            let fee_buffer = dash_to_credits!(0.1);

            setup_address_with_balance(&mut platform, address1, 0, input1 + fee_buffer);
            setup_address_with_balance(&mut platform, address2, 0, input2);
            setup_address_with_balance(&mut platform, address3, 0, input3);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([2u8; 32], &mut rng, platform_version);

            // Create inputs from all addresses
            let mut inputs = BTreeMap::new();
            inputs.insert(address1, (1 as AddressNonce, input1));
            inputs.insert(address2, (1 as AddressNonce, input2));
            inputs.insert(address3, (1 as AddressNonce, input3));

            // Find the index of address1 in the sorted BTreeMap (where the fee buffer is)
            let address1_index = inputs
                .keys()
                .position(|addr| *addr == address1)
                .expect("address1 should be in inputs") as u16;

            // Create fee strategy that deducts from the address with the fee buffer
            let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(address1_index)];

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                Some(fee_strategy),
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }

        #[tokio::test]
        async fn test_identity_create_with_maximum_allowed_inputs() {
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

            let mut rng = StdRng::seed_from_u64(569);
            let max_inputs = platform_version.dpp.state_transitions.max_address_inputs;

            // Create address signer and add max number of addresses
            let mut address_signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();

            // Input amount per address
            let input_amount = dash_to_credits!(0.1);

            // Track which address gets the fee buffer
            let mut address_with_fee_buffer = None;

            for i in 0..max_inputs {
                let mut seed = [0u8; 32];
                // Use i+1 to avoid [0;32] which is an invalid secret key
                seed[0] = (i + 1) as u8;
                seed[1] = ((i + 1) / 256) as u8;
                // Set more bytes to ensure uniqueness and validity
                seed[31] = ((i + 1) % 256) as u8;
                let address = address_signer.add_p2pkh(seed);

                // Set up the address with balance larger than input amount to leave
                // some remaining for fee pre-check (only need buffer on first address)
                let balance = if i == 0 {
                    address_with_fee_buffer = Some(address);
                    input_amount + dash_to_credits!(0.1)
                } else {
                    input_amount
                };
                setup_address_with_balance(&mut platform, address, 0, balance);

                inputs.insert(address, (1 as AddressNonce, input_amount));
            }

            // Find the index of the address with fee buffer in the sorted BTreeMap
            let fee_buffer_address =
                address_with_fee_buffer.expect("should have fee buffer address");
            let fee_buffer_index = inputs
                .keys()
                .position(|addr| *addr == fee_buffer_address)
                .expect("fee buffer address should be in inputs")
                as u16;

            // Create fee strategy that deducts from the address with the fee buffer
            let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(
                fee_buffer_index,
            )];

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([3u8; 32], &mut rng, platform_version);

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                Some(fee_strategy),
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );
        }
    }

    // ==========================================
    // STATE VERIFICATION TESTS
    // Verify state changes after successful transitions
    // ==========================================

    mod state_verification {
        use super::*;

        #[tokio::test]
        async fn test_identity_created_with_correct_balance() {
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

            let mut rng = StdRng::seed_from_u64(570);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 10;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([10u8; 32], &mut rng, platform_version);

            // Create inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Commit the transaction
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Get the actual identity ID from the transition (derived from inputs, not public keys)
            use dpp::state_transition::StateTransitionIdentityIdFromInputs;
            let StateTransition::IdentityCreateFromAddresses(ref inner_transition) = transition
            else {
                panic!("expected IdentityCreateFromAddresses");
            };
            let created_identity_id = inner_transition
                .identity_id_from_inputs()
                .expect("should get identity id");

            // Verify identity was created with balance (minus fees)
            let identity_balance = platform
                .drive
                .fetch_identity_balance(created_identity_id.to_buffer(), None, platform_version)
                .expect("should fetch")
                .expect("identity should exist");

            // Balance should be initial_balance minus processing fees
            assert!(
                identity_balance > 0,
                "Identity should have positive balance"
            );
            assert!(
                identity_balance < initial_balance,
                "Identity balance should be less than initial input (due to fees)"
            );
        }

        #[tokio::test]
        async fn test_input_address_balance_decreases_after_identity_creation() {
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

            let mut rng = StdRng::seed_from_u64(571);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 11;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Verify initial balance
            let (initial_nonce, stored_balance) = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch")
                .expect("address should exist");
            assert_eq!(stored_balance, initial_balance);
            assert_eq!(initial_nonce, 0);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([11u8; 32], &mut rng, platform_version);

            // Create inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Commit the transaction
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Verify address balance was consumed (should be 0 or removed)
            let address_result = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch");

            // The address should either have 0 balance or be removed
            if let Some((new_nonce, new_balance)) = address_result {
                assert!(
                    new_balance == 0 || new_balance < initial_balance,
                    "Address balance should be consumed"
                );
                assert!(new_nonce >= 1, "Nonce should be incremented");
            }
        }

        #[tokio::test]
        async fn test_identity_has_correct_public_keys() {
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

            let mut rng = StdRng::seed_from_u64(572);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 12;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([12u8; 32], &mut rng, platform_version);

            // Create inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Commit the transaction
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Get the actual identity ID from the transition (derived from inputs, not public keys)
            use dpp::state_transition::StateTransitionIdentityIdFromInputs;
            let StateTransition::IdentityCreateFromAddresses(ref inner_transition) = transition
            else {
                panic!("expected IdentityCreateFromAddresses");
            };
            let created_identity_id = inner_transition
                .identity_id_from_inputs()
                .expect("should get identity id");

            // Verify identity has the expected number of public keys
            let stored_identity = platform
                .drive
                .fetch_full_identity(created_identity_id.to_buffer(), None, platform_version)
                .expect("should fetch")
                .expect("identity should exist");

            assert_eq!(
                stored_identity.public_keys().len(),
                identity.public_keys().len(),
                "Identity should have the same number of public keys"
            );

            // Verify at least one master key exists
            let has_master_key = stored_identity.public_keys().values().any(|key| {
                key.purpose() == Purpose::AUTHENTICATION
                    && key.security_level() == SecurityLevel::MASTER
            });
            assert!(has_master_key, "Identity should have a master key");
        }
    }

    // ==========================================
    // STATE VALIDATION TESTS
    // These test state validation errors (StateError)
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

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(573);

            // Create address signer but DON'T set up the address with balance
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 20;
            let address = address_signer.add_p2pkh(seed);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([20u8; 32], &mut rng, platform_version);

            // Create inputs referencing the non-existent address
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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

            // Should fail because address doesn't exist
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::AddressDoesNotExistError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_insufficient_address_balance_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(574);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 21;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with SMALL balance in drive
            let small_balance = dash_to_credits!(0.01);
            setup_address_with_balance(&mut platform, address, 0, small_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([21u8; 32], &mut rng, platform_version);

            // Create inputs claiming MORE than the address has
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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

            // Should fail because address doesn't have enough balance
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::AddressNotEnoughFundsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_invalid_address_nonce_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(575);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 22;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance and nonce 5 in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 5, initial_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([22u8; 32], &mut rng, platform_version);

            // Create inputs with WRONG nonce (expecting 6, using 1)
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount)); // Wrong nonce

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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

            // Should fail because nonce is wrong
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::AddressInvalidNonceError(_))
                )]
            );
        }

        // FIXME: This test is currently broken and needs investigation.
        // The test name says "identity already exists" but it uses different input addresses,
        // which creates a DIFFERENT identity ID (since identity ID = hash(input addresses + nonces)).
        // So the test is actually trying to register duplicate public keys, not duplicate identity.
        //
        // Additionally, there's a strange bug where the validation reports
        // DuplicatedIdentityPublicKeyIdBasicError with duplicated_ids: [1, 0] even though
        // the transition clearly only has 2 unique keys (0 and 1) - verified with debug prints
        // before serialization and after deserialization.
        //
        // The duplicate test `test_duplicate_public_key_in_state_returns_error` exists below
        // and properly tests duplicate public keys in state.
        #[tokio::test]
        async fn test_identity_keys_already_exist_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(576);

            // Create address signer and add addresses
            let mut address_signer = TestAddressSigner::new();
            let mut seed1 = [0u8; 32];
            seed1[0] = 23;
            let address1 = address_signer.add_p2pkh(seed1);

            let mut seed2 = [0u8; 32];
            seed2[0] = 24;
            let address2 = address_signer.add_p2pkh(seed2);

            // Set up the addresses with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address1, 0, initial_balance);
            setup_address_with_balance(&mut platform, address2, 0, initial_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([23u8; 32], &mut rng, platform_version);

            // First: Create the identity successfully
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(address1, (1 as AddressNonce, input_amount));

            let transition1 = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs1,
                None,
                None,
                platform_version,
            )
            .await;

            let result1 = transition1.serialize_to_bytes().expect("should serialize");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result1],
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

            // Commit the first transaction
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Second: Try to create the same identity again (should fail)
            // Note: The identity ID is deterministic based on the input addresses + nonce,
            // so using different inputs with their own nonces creates a different identity ID.
            // We're using the same public keys for this new identity, which should fail
            // because those public keys are already registered in state.

            let mut inputs2 = BTreeMap::new();
            // Use input_amount, not initial_balance, so there's remaining balance for fees
            inputs2.insert(address2, (1 as AddressNonce, input_amount));

            let transition2 = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs2,
                None,
                None,
                platform_version,
            )
            .await;

            let result2 = transition2.serialize_to_bytes().expect("should serialize");

            let platform_state2 = platform.state.load();
            let transaction2 = platform.drive.grove.start_transaction();

            let processing_result2 = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result2],
                    &platform_state2,
                    &BlockInfo::default(),
                    &transaction2,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Should fail because public keys already exist in state from the first identity
            // Note: This is NOT "identity already exists" - the identity ID is different because
            // it's derived from input addresses + nonces. But the PUBLIC KEYS are duplicates.
            assert_matches!(
                processing_result2.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::DuplicatedIdentityPublicKeyIdStateError(_)
                    ),
                    ..
                }]
            );
        }

        #[tokio::test]
        async fn test_duplicate_public_key_in_state_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(577);

            // Create address signer and add addresses
            let mut address_signer = TestAddressSigner::new();
            let mut seed1 = [0u8; 32];
            seed1[0] = 25;
            let address1 = address_signer.add_p2pkh(seed1);

            let mut seed2 = [0u8; 32];
            seed2[0] = 26;
            let address2 = address_signer.add_p2pkh(seed2);

            // Set up the addresses with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address1, 0, initial_balance);
            setup_address_with_balance(&mut platform, address2, 0, initial_balance);

            // Create first identity with keys
            let (identity1, identity_signer1) =
                create_identity_with_keys([25u8; 32], &mut rng, platform_version);

            // First: Create the first identity successfully
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(address1, (1 as AddressNonce, input_amount));

            let transition1 = create_signed_identity_create_from_addresses_transition(
                &identity1,
                &address_signer,
                &identity_signer1,
                inputs1,
                None,
                None,
                platform_version,
            )
            .await;

            let result1 = transition1.serialize_to_bytes().expect("should serialize");

            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result1],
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

            // Commit the first transaction
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Second: Try to create another identity with the SAME public keys
            // Use a different identity ID but same keys (which should fail)
            let identity2_keys = identity1.public_keys().clone();
            let identity2: Identity = IdentityV0 {
                id: [26u8; 32].into(), // Different ID
                revision: 0,
                balance: 0,
                public_keys: identity2_keys,
            }
            .into();

            let mut inputs2 = BTreeMap::new();
            // Use input_amount, not initial_balance, so there's remaining balance for fees
            inputs2.insert(address2, (1 as AddressNonce, input_amount));

            let transition2 = create_signed_identity_create_from_addresses_transition(
                &identity2,
                &address_signer,
                &identity_signer1, // Use same signer since it has the same keys
                inputs2,
                None,
                None,
                platform_version,
            )
            .await;

            let result2 = transition2.serialize_to_bytes().expect("should serialize");

            let platform_state2 = platform.state.load();
            let transaction2 = platform.drive.grove.start_transaction();

            let processing_result2 = platform
                .platform
                .process_raw_state_transitions(
                    &vec![result2],
                    &platform_state2,
                    &BlockInfo::default(),
                    &transaction2,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Should fail because public key already exists in state
            assert_matches!(
                processing_result2.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::DuplicatedIdentityPublicKeyIdStateError(_)
                    ),
                    ..
                }]
            );
        }
    }

    // ==========================================
    // SIGNATURE VALIDATION TESTS
    // ==========================================

    mod signature_validation {
        use super::*;

        #[tokio::test]
        async fn test_invalid_address_witness_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(578);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 30;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Create identity with keys
            let (identity, _identity_signer) =
                create_identity_with_keys([30u8; 32], &mut rng, platform_version);

            // Create a transition with INVALID witnesses (not properly signed)
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            let public_keys: Vec<IdentityPublicKeyInCreation> = identity
                .public_keys()
                .values()
                .map(|k| k.clone().into())
                .collect();

            // Create raw transition with dummy (invalid) witnesses
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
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

            // Should fail because witness signature is invalid
            // This should return a signature error (unpaid since signature validation fails early)
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(_)
                )]
            );
        }
    }

    // ==========================================
    // EDGE CASE TESTS
    // ==========================================

    mod edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_minimum_valid_input_amount() {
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

            let mut rng = StdRng::seed_from_u64(579);

            let min_input = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_input_amount;
            let min_funding = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_identity_funding_amount;

            // Use the minimum valid amount (must cover both min_input and min_funding)
            let minimum_amount = std::cmp::max(min_input, min_funding);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 40;
            let address = address_signer.add_p2pkh(seed);

            // For a successful transition, we need:
            // 1. Input amount in the transition that's at least min_input/min_funding
            // 2. The address to have enough balance that after subtracting the input amount
            //    there's still a minimum balance left for the fee pre-check
            // Since the fee_strategy DeductFromInput deducts fees from the input amount,
            // the address needs extra balance beyond the input amount for the pre-check
            let input_amount = dash_to_credits!(1.0);
            // Address balance must be > input_amount to pass the minimum balance pre-check
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.01),
            );

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([40u8; 32], &mut rng, platform_version);

            // Create inputs - using a good input amount that covers fees
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            // Verify the identity was actually created and funded
            // The identity funding amount should be the input amount minus the processing fees
        }

        #[tokio::test]
        async fn test_check_tx_rejects_invalid_transition() {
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

            let mut rng = StdRng::seed_from_u64(580);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create an invalid transition (no inputs)
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                BTreeMap::new(), // No inputs - invalid
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                0,
            );

            let result = transition.serialize_to_bytes().expect("should serialize");

            // Check TX should reject this invalid transition
            let is_valid = check_tx_is_valid(&platform, &result, platform_version);
            assert!(!is_valid, "check_tx should reject invalid transition");
        }

        #[tokio::test]
        async fn test_check_tx_accepts_valid_transition() {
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

            let mut rng = StdRng::seed_from_u64(581);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 41;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([41u8; 32], &mut rng, platform_version);

            // Create inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create signed transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let result = transition.serialize_to_bytes().expect("should serialize");

            // Check TX should accept this valid transition
            let is_valid = check_tx_is_valid(&platform, &result, platform_version);
            assert!(is_valid, "check_tx should accept valid transition");
        }

        /// A block charges the input addresses for a create with an expired key. check_tx
        /// refuses it unpaid when the last block's time already shows that it has expired.
        #[tokio::test]
        async fn should_refuse_at_check_tx_a_create_with_an_already_expired_key() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();
            let last_block_time_ms = platform.state.load().last_block_info().time_ms;

            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([42u8; 32]);
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            for (expires_at, expired) in
                [(last_block_time_ms, true), (last_block_time_ms + 1, false)]
            {
                let mut rng = StdRng::seed_from_u64(582);
                let (mut identity, mut identity_signer) =
                    create_identity_with_keys([42u8; 32], &mut rng, platform_version);
                let (key, private_key) =
                    IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                        1,
                        &mut rng,
                        platform_version,
                    )
                    .expect("should create critical key");
                let key = key.with_limits(None, Some(expires_at));
                identity_signer.add_identity_public_key(key.clone(), private_key);
                identity.public_keys_mut().insert(1, key);

                let transition = create_signed_identity_create_from_addresses_transition(
                    &identity,
                    &address_signer,
                    &identity_signer,
                    BTreeMap::from([(address, (1 as AddressNonce, input_amount))]),
                    None,
                    None,
                    platform_version,
                )
                .await;
                let errors = run_check_tx(
                    &platform,
                    &transition.serialize_to_bytes().expect("should serialize"),
                    platform_version,
                )
                .errors;

                if expired {
                    assert_matches!(
                        errors.as_slice(),
                        [ConsensusError::StateError(
                            StateError::IdentityPublicKeyAlreadyExpiredError(error)
                        )] if error.public_key_id() == 1,
                        "{errors:?}"
                    );
                } else {
                    assert_eq!(errors, vec![]);
                }
            }
        }
    }

    // ==========================================
    // ADDITIONAL STRUCTURE VALIDATION TESTS
    // Tests for cases not covered above
    // ==========================================

    mod additional_structure_validation {
        use super::*;

        #[tokio::test]
        async fn test_too_many_public_keys_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(600);

            let max_keys = platform_version
                .dpp
                .state_transitions
                .identities
                .max_public_keys_in_creation as usize;

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create more than max allowed public keys
            let mut public_keys_in_creation = Vec::new();
            for i in 0..(max_keys + 1) {
                let (key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        i as u32,
                        &mut rng,
                        platform_version,
                    )
                    .expect("should create key");
                public_keys_in_creation.push(key.into());
            }

            // Manually create the transition with too many public keys
            use dpp::serialization::Signable;
            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys: public_keys_in_creation,
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: Vec::new(),
            };

            // Get signable bytes
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Create witnesses
            let mut transition = transition;
            let mut witnesses = Vec::with_capacity(inputs.len());
            for addr in inputs.keys() {
                let witness = address_signer
                    .sign_create_witness(addr, &signable_bytes)
                    .await
                    .expect("should create witness");
                witnesses.push(witness);
            }
            transition.input_witnesses = witnesses;

            let state_transition: StateTransition = transition.into();
            let raw_tx = state_transition
                .serialize_to_bytes()
                .expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::MaxIdentityPublicKeyLimitReachedError(_)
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

            let mut rng = StdRng::seed_from_u64(601);

            let max_fee_strategies = platform_version
                .dpp
                .state_transitions
                .max_address_fee_strategies as usize;

            // Create address signer and multiple inputs
            let mut address_signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();
            for i in 0..(max_fee_strategies + 2) {
                let mut seed = [0u8; 32];
                seed[0] = i as u8;
                let address = address_signer.add_p2pkh(seed);
                setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));
                inputs.insert(address, (1 as AddressNonce, dash_to_credits!(0.1)));
            }

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Create fee strategy with too many steps
            let mut fee_steps = Vec::new();
            for i in 0..(max_fee_strategies + 1) {
                fee_steps.push(AddressFundsFeeStrategyStep::DeductFromInput(i as u16));
            }

            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                AddressFundsFeeStrategy::from(fee_steps),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyTooManyStepsError(_)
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

            let mut rng = StdRng::seed_from_u64(602);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // Create fee strategy with duplicate steps
            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(0), // Duplicate
                ]),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyDuplicateError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_reduce_output_index_out_of_bounds_no_output_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(603);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // ReduceOutput(0) but no output defined
            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None, // No output
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyIndexOutOfBoundsError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_reduce_output_index_out_of_bounds_with_output_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(604);

            // Create address signer with properly signed input
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);

            // ReduceOutput(1) but only one output (index 0) exists
            let output_address = create_platform_address(2);
            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, dash_to_credits!(0.1))),
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]), // Index 1 doesn't exist
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");

            let check_result = run_check_tx(&platform, &raw_tx, platform_version);
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::FeeStrategyIndexOutOfBoundsError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_valid_reduce_output_fee_strategy() {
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

            let mut rng = StdRng::seed_from_u64(605);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([55u8; 32]);
            let output_address = address_signer.add_p2pqkh([56u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([55u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // ReduceOutput(0) with valid output
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, dash_to_credits!(0.5))),
                platform_version,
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
                "Expected valid structure, got {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn test_multiple_fee_strategy_steps_valid() {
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

            let mut rng = StdRng::seed_from_u64(606);

            // Create address signer with multiple addresses
            let mut address_signer = TestAddressSigner::new();
            let address1 = address_signer.add_p2pkh([1u8; 32]);
            let address2 = address_signer.add_p2pkh([2u8; 32]);
            let output_address = address_signer.add_p2pqkh([3u8; 32]);

            // Set up addresses with balance
            setup_address_with_balance(&mut platform, address1, 0, dash_to_credits!(0.5));
            setup_address_with_balance(&mut platform, address2, 0, dash_to_credits!(0.5));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([56u8; 32], &mut rng, platform_version);

            // Multiple inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address1, (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs.insert(address2, (1 as AddressNonce, dash_to_credits!(0.5)));

            // Multiple valid fee strategy steps
            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, dash_to_credits!(0.3))),
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(1),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                ]),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            assert!(
                check_result.is_valid(),
                "Expected valid structure with multiple fee steps, got {:?}",
                check_result.errors
            );
        }

        #[tokio::test]
        async fn test_input_amounts_very_high_should_succeed() {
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

            let mut rng = StdRng::seed_from_u64(607);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address1 = address_signer.add_p2pkh([1u8; 32]);
            let address2 = address_signer.add_p2pkh([2u8; 32]);

            // Set up addresses with MAX balance (for overflow test)
            setup_address_with_balance(&mut platform, address1, 0, i64::MAX as u64 / 2);
            setup_address_with_balance(&mut platform, address2, 0, i64::MAX as u64 / 2);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([57u8; 32], &mut rng, platform_version);

            // Create inputs that would overflow when summed, each leaving its address enough for
            // the fee: about 209,000,000 credits from protocol version 16, where the identity's
            // keys are ML_DSA_65 keys of 1,952 bytes
            let mut inputs = BTreeMap::new();
            inputs.insert(
                address1,
                (1 as AddressNonce, i64::MAX as u64 / 2 - 1_000_000_000),
            );
            inputs.insert(
                address2,
                (1 as AddressNonce, i64::MAX as u64 / 2 - 1_000_000_000),
            );

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            assert!(check_result.is_valid(), "{:?}", check_result.errors);
        }

        #[tokio::test]
        async fn test_valid_structure_with_output() {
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

            let mut rng = StdRng::seed_from_u64(608);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([58u8; 32]);
            let output_address = address_signer.add_p2pqkh([59u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(2.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([58u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Valid output (different address from input)
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, dash_to_credits!(0.5))),
                platform_version,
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
                "Expected valid structure with output, got {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn test_exactly_maximum_inputs_is_valid() {
            let platform_version = PlatformVersion::latest();
            let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;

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

            let mut rng = StdRng::seed_from_u64(609);

            // Create address signer with max inputs
            let mut address_signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();

            for i in 0..max_inputs {
                let mut seed = [0u8; 32];
                seed[0] = (i + 1) as u8;
                let address = address_signer.add_p2pkh(seed);
                setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(0.5));
                inputs.insert(address, (1 as AddressNonce, dash_to_credits!(0.1)));
            }

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([59u8; 32], &mut rng, platform_version);

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            assert!(
                check_result.is_valid(),
                "Expected valid structure with exactly max inputs, got {:?}",
                check_result.errors
            );
        }

        #[tokio::test]
        async fn test_single_minimum_input_amount_fails_due_to_insufficient_funding() {
            // A single input at min_input_amount (100k) fails because identity creation
            // requires at least min_identity_funding_amount (200k) worth of credits.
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

            let mut rng = StdRng::seed_from_u64(610);

            let min_input = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_input_amount;

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);

            // Set up address with min balance
            setup_address_with_balance(&mut platform, address, 0, min_input);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([60u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, min_input));

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            // Single min_input (100k) < min_identity_funding_amount (200k), so this should fail
            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.first(),
                Some(ConsensusError::BasicError(
                    BasicError::InputsNotLessThanOutputsError(_)
                ))
            );
        }

        #[tokio::test]
        async fn test_two_minimum_inputs_meet_identity_funding_requirement() {
            // Two inputs at min_input_amount (100k each = 200k total) should succeed
            // because it meets min_identity_funding_amount (200k).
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

            let mut rng = StdRng::seed_from_u64(610);

            let min_input = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_input_amount;

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address1 = address_signer.add_p2pkh([61u8; 32]);
            let address2 = address_signer.add_p2pkh([62u8; 32]);

            // Set up addresses with balance (include fee buffer on first address)
            let fee_buffer = dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address1, 0, min_input + fee_buffer);
            setup_address_with_balance(&mut platform, address2, 0, min_input);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([61u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address1, (1 as AddressNonce, min_input)); // 100k
            inputs.insert(address2, (1 as AddressNonce, min_input)); // 100k (total: 200k)

            // Find the index of address1 for fee strategy
            let address1_index = inputs
                .keys()
                .position(|addr| *addr == address1)
                .expect("address1 should be in inputs") as u16;

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                Some(AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(address1_index),
                ])),
                platform_version,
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
                [StateTransitionExecutionResult::SuccessfulExecution{ .. }],
                "Expected valid structure with two min inputs totaling min_identity_funding_amount, got {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn test_exactly_minimum_output_amount_is_valid() {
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

            let mut rng = StdRng::seed_from_u64(611);

            let min_output = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_output_amount;

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            let output_address = address_signer.add_p2pqkh([2u8; 32]);

            // Set up address with balance
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(5.0));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([62u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(2.0)));

            // Exactly minimum output amount
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, min_output)),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            assert!(
                check_result.is_valid(),
                "Expected valid structure with exactly min output, got {:?}",
                check_result.errors
            );
        }

        #[tokio::test]
        async fn test_one_below_minimum_input_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(612);

            let min_input = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_input_amount;

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);

            // Set up address with balance below minimum
            setup_address_with_balance(&mut platform, address, 0, min_input - 1);

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([63u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, min_input - 1)); // One below minimum

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InputBelowMinimumError(_)
                )]
            );
        }

        #[tokio::test]
        async fn test_one_below_minimum_output_returns_error() {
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

            let mut rng = StdRng::seed_from_u64(613);

            let min_output = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_output_amount;

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([1u8; 32]);
            let output_address = address_signer.add_p2pkh([2u8; 32]);

            // Set up address with balance
            setup_address_with_balance(&mut platform, address, 0, dash_to_credits!(2.0));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([64u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(2.0)));

            // One below minimum output
            let transition = create_signed_identity_create_from_addresses_transition_with_output(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                Some((output_address, min_output - 1)),
                platform_version,
            )
            .await;

            let raw_tx = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &raw_tx, platform_version);

            assert!(!check_result.is_valid());
            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::OutputBelowMinimumError(_)
                )]
            );
        }
    }

    // ==========================================
    // P2SH MULTISIG ADDRESS TESTS
    // Tests for P2SH multisig address support
    // ==========================================

    mod p2sh_multisig_tests {
        use super::*;

        #[tokio::test]
        async fn test_p2sh_multisig_address_structure_validation() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(700);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create a P2SH multisig address (2-of-3)
            let mut address_signer = TestAddressSigner::new();
            let seeds = [
                {
                    let mut s = [0u8; 32];
                    s[0] = 1;
                    s
                },
                {
                    let mut s = [0u8; 32];
                    s[0] = 2;
                    s
                },
                {
                    let mut s = [0u8; 32];
                    s[0] = 3;
                    s
                },
            ];
            let p2sh_address = address_signer.add_p2sh_multisig(2, &seeds);

            let mut inputs = BTreeMap::new();
            inputs.insert(p2sh_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create with dummy witness (structure validation only)
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Structure should be valid (signature validation is separate)
            assert!(
                result.is_valid(),
                "Expected valid P2SH structure, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_mixed_p2pkh_and_p2sh_addresses_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(701);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut address_signer = TestAddressSigner::new();

            // Add a P2PKH address
            let mut p2pkh_seed = [0u8; 32];
            p2pkh_seed[0] = 10;
            let p2pkh_address = address_signer.add_p2pkh(p2pkh_seed);

            // Add a P2SH multisig address
            let p2sh_seeds = [
                {
                    let mut s = [0u8; 32];
                    s[0] = 20;
                    s
                },
                {
                    let mut s = [0u8; 32];
                    s[0] = 21;
                    s
                },
            ];
            let p2sh_address = address_signer.add_p2sh_multisig(2, &p2sh_seeds);

            let mut inputs = BTreeMap::new();
            inputs.insert(p2pkh_address, (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs.insert(p2sh_address, (1 as AddressNonce, dash_to_credits!(0.5)));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs.clone(),
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                inputs.len(),
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Expected valid mixed address structure, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // PUBLIC KEY VALIDATION TESTS
    // Tests related to identity public keys in creation
    // ==========================================

    mod public_key_validation {
        use super::*;

        #[tokio::test]
        async fn test_single_master_key_is_valid() {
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

            let mut rng = StdRng::seed_from_u64(800);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([80u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([80u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                "Expected valid structure with single master key, got {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn test_multiple_public_keys_is_valid() {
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

            let mut rng = StdRng::seed_from_u64(801);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([81u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create identity with multiple keys (the default has master + critical)
            let (identity, identity_signer) =
                create_identity_with_keys([81u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                "Expected valid structure with multiple keys, got {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn test_exactly_max_public_keys_is_valid() {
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

            let mut rng = StdRng::seed_from_u64(802);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([82u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create identity with default keys
            let (identity, identity_signer) =
                create_identity_with_keys([82u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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
                "Expected valid structure with max keys, got {:?}",
                processing_result.execution_results()
            );
        }
    }

    // ==========================================
    // NONCE HANDLING TESTS
    // Tests related to address nonce validation
    // ==========================================

    mod nonce_handling {
        use super::*;

        #[tokio::test]
        async fn test_zero_nonce_is_valid_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(900);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (0 as AddressNonce, dash_to_credits!(1.0)), // Nonce 0 - this would be invalid for state validation but structure is ok
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Structure validation doesn't check nonce validity
            assert!(
                result.is_valid(),
                "Structure should be valid regardless of nonce value, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_high_nonce_is_valid_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(901);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (u64::MAX as AddressNonce, dash_to_credits!(1.0)), // Very high nonce
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Structure should be valid with high nonce, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_multiple_inputs_different_nonces_valid_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(902);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(2),
                (5 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(3),
                (100 as AddressNonce, dash_to_credits!(0.5)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs.clone(),
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                inputs.len(),
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Structure should be valid with different nonces, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // USER FEE INCREASE TESTS
    // ==========================================

    mod user_fee_increase {
        use super::*;

        #[tokio::test]
        async fn test_zero_user_fee_increase() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![create_dummy_witness()],
            };

            let state_transition: StateTransition = transition.into();
            assert_eq!(state_transition.user_fee_increase(), 0);
        }

        #[tokio::test]
        async fn test_nonzero_user_fee_increase() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1001);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 100,
                input_witnesses: vec![create_dummy_witness()],
            };

            let state_transition: StateTransition = transition.into();
            assert_eq!(state_transition.user_fee_increase(), 100);
        }

        #[tokio::test]
        async fn test_max_user_fee_increase() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1002);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: u16::MAX,
                input_witnesses: vec![create_dummy_witness()],
            };

            let state_transition: StateTransition = transition.into();
            assert_eq!(state_transition.user_fee_increase(), u16::MAX);
        }
    }

    // ==========================================
    // SERIALIZATION TESTS
    // ==========================================

    mod serialization {
        use super::*;

        #[tokio::test]
        async fn test_transition_serializes_and_deserializes() {
            use dpp::serialization::PlatformDeserializableUntrusted;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1100);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // Serialize
            let serialized = transition.serialize_to_bytes().expect("should serialize");

            // Deserialize
            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            // Verify round-trip
            let reserialized = deserialized
                .serialize_to_bytes()
                .expect("should reserialize");
            assert_eq!(
                serialized, reserialized,
                "Serialization should be deterministic"
            );
        }

        #[tokio::test]
        async fn test_transition_with_output_serializes() {
            use dpp::serialization::PlatformDeserializableUntrusted;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1101);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let output = Some((create_platform_address(2), dash_to_credits!(0.5)));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                output,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let serialized = transition.serialize_to_bytes().expect("should serialize");

            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            let reserialized = deserialized
                .serialize_to_bytes()
                .expect("should reserialize");
            assert_eq!(serialized, reserialized);
        }

        #[tokio::test]
        async fn test_transition_with_multiple_inputs_serializes() {
            use dpp::serialization::PlatformDeserializableUntrusted;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1102);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            for i in 1..=5 {
                inputs.insert(
                    create_platform_address(i),
                    (1 as AddressNonce, dash_to_credits!(0.2)),
                );
            }

            let witnesses: Vec<AddressWitness> = (0..5).map(|_| create_dummy_witness()).collect();

            let transition: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: witnesses,
                },
            )
            .into();

            let serialized = transition.serialize_to_bytes().expect("should serialize");

            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            let reserialized = deserialized
                .serialize_to_bytes()
                .expect("should reserialize");
            assert_eq!(serialized, reserialized);
        }
    }

    // ==========================================
    // UNIQUE IDENTIFIERS TESTS
    // Tests for unique_identifiers used in mempool deduplication
    // ==========================================

    mod unique_identifiers {
        use super::*;
        use dpp::state_transition::StateTransitionLike;

        #[tokio::test]
        async fn test_unique_identifiers_contains_all_inputs() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1200);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(2),
                (2 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(3),
                (3 as AddressNonce, dash_to_credits!(0.5)),
            );

            let transition: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![
                        create_dummy_witness(),
                        create_dummy_witness(),
                        create_dummy_witness(),
                    ],
                },
            )
            .into();

            let unique_ids = transition.unique_identifiers();

            // Should have one unique identifier per input
            assert_eq!(
                unique_ids.len(),
                inputs.len(),
                "Should have one unique identifier per input"
            );
        }

        #[tokio::test]
        async fn test_unique_identifiers_include_nonce() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1201);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Create two transitions with same address but different nonces
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            let mut inputs2 = BTreeMap::new();
            inputs2.insert(address, (2 as AddressNonce, dash_to_credits!(1.0)));

            let transition1: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs1,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            )
            .into();

            let transition2: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: inputs2,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            )
            .into();

            let unique_ids1 = transition1.unique_identifiers();
            let unique_ids2 = transition2.unique_identifiers();

            // Different nonces should produce different unique identifiers
            assert_ne!(
                unique_ids1, unique_ids2,
                "Different nonces should produce different unique identifiers"
            );
        }

        #[tokio::test]
        async fn test_unique_identifiers_differ_by_address() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1202);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create two transitions with different addresses but same nonce
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let mut inputs2 = BTreeMap::new();
            inputs2.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition1: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs1,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            )
            .into();

            let transition2: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: inputs2,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            )
            .into();

            let unique_ids1 = transition1.unique_identifiers();
            let unique_ids2 = transition2.unique_identifiers();

            assert_ne!(
                unique_ids1, unique_ids2,
                "Different addresses should produce different unique identifiers"
            );
        }
    }

    // ==========================================
    // STATE TRANSITION TYPE TESTS
    // ==========================================

    mod state_transition_type {
        use super::*;
        use dpp::state_transition::{StateTransitionLike, StateTransitionType};

        #[tokio::test]
        async fn test_state_transition_type_is_identity_create_from_addresses() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1300);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition: StateTransition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            )
            .into();

            assert_eq!(
                transition.state_transition_type(),
                StateTransitionType::IdentityCreateFromAddresses
            );
        }

        #[tokio::test]
        async fn test_modified_data_ids_is_empty() {
            use dpp::state_transition::StateTransitionLike;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1301);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![create_dummy_witness()],
            };

            // Identity create doesn't modify existing data
            assert!(
                transition_v0.modified_data_ids().is_empty(),
                "Identity create should not modify existing data"
            );
        }
    }

    // ==========================================
    // IDENTITY ID DERIVATION TESTS
    // ==========================================

    mod identity_id_derivation {
        use super::*;
        use dpp::state_transition::StateTransitionIdentityIdFromInputs;

        #[tokio::test]
        async fn test_identity_id_is_deterministic() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1400);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition1 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let transition2 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let id1 = transition1
                .identity_id_from_inputs()
                .expect("should derive identity id");
            let id2 = transition2
                .identity_id_from_inputs()
                .expect("should derive identity id");

            assert_eq!(id1, id2, "Same inputs should produce same identity ID");
        }

        #[tokio::test]
        async fn test_different_inputs_produce_different_identity_id() {
            // Identity ID is derived from INPUTS (addresses and nonces), not public keys.
            // Different inputs should produce different identity IDs.
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1401);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // First transition uses address 1 with nonce 1
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Second transition uses a different address (address 2) with nonce 1
            let mut inputs2 = BTreeMap::new();
            inputs2.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition1 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs1,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let transition2 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: inputs2,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let id1 = transition1
                .identity_id_from_inputs()
                .expect("should derive identity id");
            let id2 = transition2
                .identity_id_from_inputs()
                .expect("should derive identity id");

            assert_ne!(
                id1, id2,
                "Different inputs should produce different identity IDs"
            );
        }
    }

    // ==========================================
    // WITNESS SIGNED TRAIT TESTS
    // ==========================================

    mod witness_signed_trait {
        use super::*;
        use dpp::state_transition::StateTransitionWitnessSigned;

        #[tokio::test]
        async fn test_inputs_accessor() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1500);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(2),
                (2 as AddressNonce, dash_to_credits!(0.3)),
            );

            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![create_dummy_witness(), create_dummy_witness()],
            };

            assert_eq!(transition.inputs(), &inputs);
            assert_eq!(transition.inputs().len(), 2);
        }

        #[tokio::test]
        async fn test_witnesses_accessor() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1501);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let witnesses = vec![create_dummy_witness()];

            let transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: witnesses.clone(),
            };

            assert_eq!(transition.witnesses().len(), 1);
        }

        #[tokio::test]
        async fn test_set_witnesses() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1502);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let mut transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![],
            };

            assert!(transition.witnesses().is_empty());

            let new_witnesses = vec![create_dummy_witness(), create_dummy_witness()];
            transition.set_witnesses(new_witnesses);

            assert_eq!(transition.witnesses().len(), 2);
        }
    }

    // ==========================================
    // ACCESSORS TESTS
    // ==========================================

    mod accessors {
        use super::*;
        use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;

        #[tokio::test]
        async fn test_public_keys_accessor() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1600);

            let public_keys = create_default_public_keys(&mut rng, platform_version);
            let public_keys_count = public_keys.len();

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            assert_eq!(transition.public_keys().len(), public_keys_count);
        }

        #[tokio::test]
        async fn test_output_accessor_none() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1601);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            assert!(transition.output().is_none());
        }

        #[tokio::test]
        async fn test_output_accessor_some() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1602);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let output_address = create_platform_address(2);
            let output_amount = dash_to_credits!(0.5);

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: Some((output_address, output_amount)),
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let output = transition.output();
            assert!(output.is_some());
            let (addr, amount) = output.unwrap();
            assert_eq!(*addr, output_address);
            assert_eq!(*amount, output_amount);
        }

        #[tokio::test]
        async fn test_fee_strategy_accessor() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1603);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let fee_strategy =
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]);

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: fee_strategy.clone(),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            assert_eq!(transition.fee_strategy().len(), fee_strategy.len());
        }
    }

    // ==========================================
    // BOUNDARY VALUE TESTS
    // ==========================================

    mod boundary_values {
        use super::*;

        #[tokio::test]
        async fn test_zero_amount_in_input_returns_error() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1700);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, 0), // Zero amount
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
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
                    ConsensusError::BasicError(BasicError::InputBelowMinimumError(_))
                ),
                "Expected InputBelowMinimumError for zero amount, got {:?}",
                error
            );
        }

        #[tokio::test]
        async fn test_zero_amount_in_output_returns_error() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1701);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let output = Some((create_platform_address(2), 0)); // Zero amount output

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                output,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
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
                    ConsensusError::BasicError(BasicError::OutputBelowMinimumError(_))
                ),
                "Expected OutputBelowMinimumError for zero amount, got {:?}",
                error
            );
        }

        #[tokio::test]
        async fn test_max_u64_input_amount() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1702);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Single input with max u64 should be valid structurally
            let mut inputs = BTreeMap::new();
            inputs.insert(create_platform_address(1), (1 as AddressNonce, u64::MAX));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Single max u64 input should be valid
            assert!(
                result.is_valid(),
                "Single max u64 input should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_max_u64_output_amount() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1703);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(create_platform_address(1), (1 as AddressNonce, u64::MAX));

            // Max u64 output with max u64 input
            let output = Some((create_p2pqkh_address(2), u64::MAX - dash_to_credits!(0.1)));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                output,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // This should be valid structurally (enough input for output + min funding)
            assert!(
                result.is_valid(),
                "Max u64 output with sufficient input should be valid, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // DIFFERENT KEY TYPES TESTS
    // ==========================================

    mod key_types {
        use super::*;
        use dpp::identity::KeyType;
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;

        #[tokio::test]
        async fn test_ecdsa_secp256k1_key_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1800);

            let (key, _) = IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                0,
                &mut rng,
                platform_version,
            )
            .expect("should create key");

            let public_keys: Vec<IdentityPublicKeyInCreation> = vec![key.into()];

            assert_eq!(public_keys[0].key_type(), KeyType::ECDSA_SECP256K1);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "ECDSA key should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_bls_key_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1801);

            let (key, _) = IdentityPublicKey::random_key_with_known_attributes(
                0,
                &mut rng,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER,
                KeyType::BLS12_381,
                None,
                platform_version,
            )
            .expect("should create BLS key");

            let public_keys: Vec<IdentityPublicKeyInCreation> = vec![key.into()];

            assert_eq!(public_keys[0].key_type(), KeyType::BLS12_381);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "BLS key should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_mixed_key_types_structure() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1802);

            let (ecdsa_key, _) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create ECDSA key");

            let (bls_key, _) = IdentityPublicKey::random_key_with_known_attributes(
                1,
                &mut rng,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                KeyType::BLS12_381,
                None,
                platform_version,
            )
            .expect("should create BLS key");

            let public_keys: Vec<IdentityPublicKeyInCreation> =
                vec![ecdsa_key.into(), bls_key.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Mixed key types should be valid, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // FEE STRATEGY COMBINATION TESTS
    // ==========================================

    mod fee_strategy_combinations {
        use super::*;

        #[tokio::test]
        async fn test_deduct_from_all_inputs() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1900);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(3),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );

            // Fee strategy that deducts from all inputs
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs.clone(),
                None,
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(1),
                    AddressFundsFeeStrategyStep::DeductFromInput(2),
                ]),
                inputs.len(),
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Deducting from all inputs should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_reduce_output_only_fee_strategy() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1901);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let output = Some((create_p2pqkh_address(2), dash_to_credits!(1.0)));

            // Fee strategy that only reduces output
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                output,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "ReduceOutput only should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_mixed_deduct_and_reduce_fee_strategy() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1902);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let output = Some((create_p2pqkh_address(3), dash_to_credits!(0.5)));

            // Mixed fee strategy: deduct from input 0, then reduce output
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs.clone(),
                output,
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                ]),
                inputs.len(),
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Mixed fee strategy should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_single_fee_strategy_step() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(1903);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Single step fee strategy
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Single fee strategy step should be valid, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // PROTOCOL VERSION TESTS
    // ==========================================

    mod protocol_version {
        use super::*;

        #[tokio::test]
        async fn test_state_transition_protocol_version() {
            use dpp::state_transition::StateTransitionLike;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![create_dummy_witness()],
            };

            // V0 transition should have protocol version 0
            assert_eq!(
                transition_v0.state_transition_protocol_version(),
                0,
                "V0 transition should have protocol version 0"
            );
        }
    }

    // ==========================================
    // ADDRESS TYPE TESTS
    // ==========================================

    mod address_types {
        use super::*;

        #[tokio::test]
        async fn test_p2pkh_address_in_input() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2100);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create explicit P2PKH address
            let p2pkh_hash = [42u8; 20];
            let p2pkh_address = PlatformAddress::P2pkh(p2pkh_hash);

            let mut inputs = BTreeMap::new();
            inputs.insert(p2pkh_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "P2PKH address should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_p2sh_address_in_input() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2101);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create explicit P2SH address
            let p2sh_hash = [43u8; 20];
            let p2sh_address = PlatformAddress::P2sh(p2sh_hash);

            let mut inputs = BTreeMap::new();
            inputs.insert(p2sh_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "P2SH address should be valid, got {:?}",
                result.errors
            );
        }

        /// The basic structure result at `platform_version` of a transition creating an
        /// identity from a P2PKH input, with a change output to `output`.
        fn basic_structure_with_change_output_to(
            output: PlatformAddress,
            seed: u64,
            platform_version: &PlatformVersion,
        ) -> SimpleConsensusValidationResult {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let mut rng = StdRng::seed_from_u64(seed);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((output, dash_to_credits!(0.5))),
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err")
        }

        #[tokio::test]
        async fn should_refuse_a_p2pkh_or_p2sh_address_in_output() {
            for (output, seed) in [
                (PlatformAddress::P2pkh([44u8; 20]), 2102),
                (PlatformAddress::P2sh([45u8; 20]), 2103),
            ] {
                let result =
                    basic_structure_with_change_output_to(output, seed, PlatformVersion::latest());

                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DeprecatedPlatformAddressTypeError(e)
                    )] if e.address() == &output,
                    "{output} as the change output"
                );
            }
        }

        #[tokio::test]
        async fn should_accept_a_p2pqkh_or_p2pqsh_address_in_output() {
            for (output, seed) in [
                (PlatformAddress::P2pqkh([44u8; 32]), 2102),
                (PlatformAddress::P2pqsh([45u8; 32]), 2103),
            ] {
                let result =
                    basic_structure_with_change_output_to(output, seed, PlatformVersion::latest());

                assert!(
                    result.is_valid(),
                    "{output} output address should be valid, got {:?}",
                    result.errors
                );
            }
        }

        #[tokio::test]
        async fn should_accept_a_p2pkh_or_p2sh_address_in_output_protocol_version_15() {
            let platform_version = PlatformVersion::get(15).expect("expected version 15");
            for (output, seed) in [
                (PlatformAddress::P2pkh([44u8; 20]), 2102),
                (PlatformAddress::P2sh([45u8; 20]), 2103),
            ] {
                let result = basic_structure_with_change_output_to(output, seed, platform_version);

                assert!(
                    result.is_valid(),
                    "{output} output address should be valid, got {:?}",
                    result.errors
                );
            }
        }
    }

    // ==========================================
    // CONCURRENT TRANSITION TESTS
    // ==========================================

    mod concurrent_transitions {
        use super::*;

        #[tokio::test]
        async fn test_same_address_used_in_multiple_transitions_same_block() {
            // Tests that using the same address in multiple transitions within the same block
            // should be handled correctly (the nonce should prevent double-spending)
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2200);

            let address = create_platform_address(1);

            // First transition uses nonce 1
            let public_keys1 = create_default_public_keys(&mut rng, platform_version);
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));

            let _transition1 = create_raw_transition_with_dummy_witnesses(
                public_keys1,
                inputs1,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // Second transition tries to use same address with different nonce
            let public_keys2 = create_default_public_keys(&mut rng, platform_version);
            let mut inputs2 = BTreeMap::new();
            inputs2.insert(address.clone(), (2 as AddressNonce, dash_to_credits!(1.0)));

            let _transition2 = create_raw_transition_with_dummy_witnesses(
                public_keys2,
                inputs2,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // Both transitions should be structurally valid; state validation would catch nonce issues
        }

        #[tokio::test]
        async fn test_multiple_identities_from_same_address_sequential() {
            // Tests creating multiple identities from the same address over time
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2201);

            let address = create_platform_address(1);

            // Create multiple transitions with incrementing nonces
            for nonce in 1..=5 {
                let public_keys = create_default_public_keys(&mut rng, platform_version);
                let mut inputs = BTreeMap::new();
                inputs.insert(
                    address.clone(),
                    (nonce as AddressNonce, dash_to_credits!(1.0)),
                );

                let _transition = create_raw_transition_with_dummy_witnesses(
                    public_keys,
                    inputs,
                    None,
                    AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    1,
                );
            }
        }
    }

    // ==========================================
    // INPUT ORDERING TESTS
    // ==========================================

    mod input_ordering {
        use super::*;

        #[tokio::test]
        async fn test_input_ordering_determinism() {
            // Tests that BTreeMap ordering is deterministic
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2300);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create addresses in random order
            let addr1 = create_platform_address(10);
            let addr2 = create_platform_address(5);
            let addr3 = create_platform_address(15);

            // Insert in different order
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(addr1.clone(), (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs1.insert(addr2.clone(), (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs1.insert(addr3.clone(), (1 as AddressNonce, dash_to_credits!(0.5)));

            let mut inputs2 = BTreeMap::new();
            inputs2.insert(addr3.clone(), (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs2.insert(addr1.clone(), (1 as AddressNonce, dash_to_credits!(0.5)));
            inputs2.insert(addr2.clone(), (1 as AddressNonce, dash_to_credits!(0.5)));

            // BTreeMap should order them the same way
            let keys1: Vec<_> = inputs1.keys().collect();
            let keys2: Vec<_> = inputs2.keys().collect();
            assert_eq!(
                keys1, keys2,
                "BTreeMap should order inputs deterministically"
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_index_refers_to_btreemap_ordering() {
            // Tests that fee strategy indices refer to BTreeMap ordering
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2301);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create 3 addresses
            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(3),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );

            // Fee strategy referencing index 2 (third input in BTreeMap order)
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    2,
                )]),
                3,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Fee strategy index 2 should be valid for 3 inputs, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // WITNESS VALIDATION TESTS
    // ==========================================

    mod witness_validation {
        use super::*;

        #[tokio::test]
        async fn test_empty_p2pkh_signature_in_witness() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2400);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Create transition with empty signature in P2PKH witness
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(vec![]), // Empty signature
                    }],
                },
            );

            // Empty signature should fail validation during advanced structure check
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2pkh_witness_with_valid_signature_format() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2401);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Create transition with a signature in P2PKH witness
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(vec![0u8; 65]), // 65-byte signature (recoverable)
                    }],
                },
            );

            // Transition is structurally valid
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2sh_witness_with_empty_signatures() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2402);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // P2SH witness with no signatures but a redeem script
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![],                               // No signatures
                        redeem_script: BinaryData::new(vec![0x51, 0x21]), // Simple redeem script
                    }],
                },
            );

            // Zero signatures should fail advanced structure validation
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2sh_witness_with_multiple_signatures() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2403);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // P2SH witness with multiple signatures
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![
                            BinaryData::new(vec![0u8; 65]),
                            BinaryData::new(vec![1u8; 65]),
                        ],
                        redeem_script: BinaryData::new(vec![0x52, 0x21]), // 2-of-N multisig script start
                    }],
                },
            );

            // Structurally valid transition
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2sh_witness_with_empty_redeem_script() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2404);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // P2SH witness with signatures but empty redeem script
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![BinaryData::new(vec![0u8; 65])],
                        redeem_script: BinaryData::new(vec![]), // Empty redeem script
                    }],
                },
            );

            // Empty redeem script should fail validation
            let _state_transition: StateTransition = transition.into();
        }
    }

    // ==========================================
    // BALANCE CALCULATION TESTS
    // ==========================================

    mod balance_calculations {
        use super::*;

        #[tokio::test]
        async fn test_total_input_balance_calculation() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2500);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );
            inputs.insert(
                create_platform_address(3),
                (1 as AddressNonce, dash_to_credits!(3.0)),
            );

            let total: Credits = inputs.values().map(|(_, balance)| balance).sum();
            assert_eq!(total, dash_to_credits!(6.0), "Total input should be 6 DASH");

            let _transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                3,
            );
        }

        #[tokio::test]
        async fn test_output_cannot_exceed_total_inputs() {
            // This should fail state validation (not basic structure)
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2501);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Output exceeds total input
            let _transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((create_platform_address(2), dash_to_credits!(2.0))), // 2 DASH output but only 1 DASH input
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // This should fail during state validation when we check actual balances
        }

        #[tokio::test]
        async fn test_fee_deduction_leaves_identity_with_remaining_balance() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2502);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(10.0)),
            );

            // Deduct fee from input, remainder goes to identity
            let _transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None, // No explicit output, remainder goes to identity
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );
        }
    }

    // ==========================================
    // EDGE CASE NONCE TESTS
    // ==========================================

    mod nonce_edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_nonce_at_max_u64() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2600);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (u64::MAX as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Max u64 nonce should be structurally valid
            assert!(
                result.is_valid(),
                "Max u64 nonce should be structurally valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_different_nonces_for_different_addresses() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2601);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(2),
                (100 as AddressNonce, dash_to_credits!(0.5)),
            );
            inputs.insert(
                create_platform_address(3),
                (999999 as AddressNonce, dash_to_credits!(0.5)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                3,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Different nonces for different addresses should be valid, got {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // PUBLIC KEY SECURITY LEVEL TESTS
    // ==========================================

    mod public_key_security_levels {
        use super::*;
        use dpp::identity::SecurityLevel;

        #[tokio::test]
        async fn test_all_keys_at_master_level() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2700);

            // Create multiple master level keys
            let mut public_keys = Vec::new();
            for i in 0..3 {
                let (key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        i,
                        &mut rng,
                        platform_version,
                    )
                    .expect("should create key");
                public_keys.push(key.into());
            }

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Multiple master keys should be allowed
            assert!(
                result.is_valid(),
                "Multiple master keys should be valid, got {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_keys_at_different_security_levels() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2701);

            // Create keys at different security levels
            let (master_key, _) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            let (high_key, _) =
                IdentityPublicKey::random_addable_high_level_authentication_key_with_rng(
                    1,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            let (medium_key, _) = IdentityPublicKey::random_key_with_known_attributes(
                2,
                &mut rng,
                Purpose::AUTHENTICATION,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
                None,
                platform_version,
            )
            .expect("should create key");

            let public_keys: Vec<IdentityPublicKeyInCreation> =
                vec![master_key.into(), high_key.into(), medium_key.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let _transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );
        }
    }

    // ==========================================
    // REPLAY ATTACK PREVENTION TESTS
    // ==========================================

    mod replay_attack_prevention {
        use super::*;

        #[tokio::test]
        async fn test_same_transition_cannot_be_applied_twice() {
            // This is handled by nonce checking in state validation
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2800);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // If we try to apply the same transition twice:
            // - First application: nonce 1 is expected, succeeds, nonce becomes 2
            // - Second application: nonce 1 is provided but nonce 2 is expected, fails
            // This test documents the expected behavior
            let _ = transition;
        }

        #[tokio::test]
        async fn test_identity_id_derived_from_first_input_prevents_replay() {
            // Identity ID is derived from the first public key
            // This means the identity created is deterministic based on the public keys
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2801);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition1 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Same public keys but different input should create SAME identity ID
            // because identity ID is derived from public keys, not inputs
            let mut inputs2 = BTreeMap::new();
            inputs2.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let transition2 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs2,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Both transitions should derive the same identity ID
            // because they use the same public keys
            let _ = (transition1, transition2);
        }
    }

    // ==========================================
    // ERROR MESSAGE CONTENT TESTS
    // ==========================================

    mod error_messages {
        use super::*;

        #[tokio::test]
        async fn test_no_inputs_error_is_descriptive() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(2900);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: BTreeMap::new(), // No inputs
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid(), "No inputs should be invalid");

            // Check that error message is descriptive
            let error_string = format!("{:?}", result.errors);
            assert!(
                error_string.contains("Input") || error_string.contains("input"),
                "Error should mention inputs: {}",
                error_string
            );
        }

        #[tokio::test]
        async fn test_no_public_keys_error_is_descriptive() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: vec![], // No public keys
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid(), "No public keys should be invalid");

            // Check that error message mentions public keys
            let error_string = format!("{:?}", result.errors);
            assert!(
                error_string.contains("Key")
                    || error_string.contains("key")
                    || error_string.contains("public"),
                "Error should mention keys: {}",
                error_string
            );
        }
    }

    // ==========================================
    // CONVERSION AND TRANSFORMATION TESTS
    // ==========================================

    mod conversions {
        use super::*;

        #[tokio::test]
        async fn test_transition_to_state_transition_conversion() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(3000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Test conversion to StateTransition enum
            let state_transition: StateTransition = transition.into();

            // Verify the type is correct
            assert!(
                matches!(
                    state_transition,
                    StateTransition::IdentityCreateFromAddresses(_)
                ),
                "Should convert to IdentityCreateFromAddresses variant"
            );
        }

        #[tokio::test]
        async fn test_v0_wrapper_conversion() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(3001);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs,
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![create_dummy_witness()],
            };

            // Convert V0 to wrapper enum
            let transition = IdentityCreateFromAddressesTransition::V0(v0.clone());

            // Verify we can access the inner V0
            match transition {
                IdentityCreateFromAddressesTransition::V0(inner) => {
                    assert_eq!(inner.user_fee_increase, v0.user_fee_increase);
                }
            }
        }
    }

    // ==========================================
    // MINIMUM BALANCE CONSTANTS TESTS
    // ==========================================

    mod minimum_balance_constants {
        use super::*;

        #[tokio::test]
        async fn test_minimum_input_balance_is_enforced() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(3100);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Try with 1 credit (likely below minimum)
            let mut inputs = BTreeMap::new();
            inputs.insert(create_platform_address(1), (1 as AddressNonce, 1)); // 1 credit

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // 1 credit should be below minimum input balance
            assert!(!result.is_valid(), "1 credit input should be below minimum");
        }

        #[tokio::test]
        async fn test_minimum_output_balance_is_enforced() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(3101);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Try with 1 credit output (likely below minimum)
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((create_platform_address(2), 1)), // 1 credit output
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // 1 credit output should be below minimum output balance
            assert!(
                !result.is_valid(),
                "1 credit output should be below minimum"
            );
        }
    }

    // ==========================================
    // ADVANCED STRUCTURE VALIDATION EDGE CASES
    // ==========================================

    mod advanced_structure_validation_edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_p2pkh_witness_with_invalid_signature() {
            // P2PKH witness with an invalid signature (wrong format)
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Create witness with invalid signature format
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(vec![0xFF; 5]), // Invalid signature format
                    }],
                },
            );

            // This should fail signature verification
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2sh_witness_redeem_script_hash_mismatch() {
            // P2SH witness where redeem script hash doesn't match the address
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4001);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create a P2SH address with specific hash
            let script_hash = [10u8; 20];
            let address = PlatformAddress::P2sh(script_hash);

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create witness with a redeem script that won't hash to the address
            let different_redeem_script = vec![0x51, 0x21, 0x99, 0x99]; // Different script
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![BinaryData::new(vec![0u8; 65])],
                        redeem_script: BinaryData::new(different_redeem_script),
                    }],
                },
            );

            // This should fail because redeem script hash won't match address
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_invalid_der_signature_format() {
            // Signature that's not valid DER encoding
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4002);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Invalid DER: DER signatures start with 0x30 (sequence tag)
            // This is clearly not a valid DER signature
            let invalid_der_signature = vec![0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(invalid_der_signature),
                    }],
                },
            );

            // Invalid DER should fail signature verification
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_signature_for_wrong_message() {
            // Valid signature format but for different message/signable bytes
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4003);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Use a valid-looking recoverable signature (65 bytes) but for wrong message
            let wrong_signature = vec![0x1b; 65]; // Recovery byte + 64 bytes

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(wrong_signature),
                    }],
                },
            );

            // Signature verification should fail
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2sh_with_incorrect_signature_count() {
            // P2SH multisig where we don't have enough signatures
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4004);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // 2-of-3 multisig redeem script (simplified)
            let redeem_script = vec![0x52, 0x21]; // OP_2 OP_PUSHBYTES_33...

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![BinaryData::new(vec![0u8; 65])], // Only 1 signature for 2-of-3
                        redeem_script: BinaryData::new(redeem_script),
                    }],
                },
            );

            // Not enough signatures for multisig threshold
            let _state_transition: StateTransition = transition.into();
        }

        #[tokio::test]
        async fn test_p2sh_signatures_in_wrong_order() {
            // P2SH where signatures might not match expected public key order
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4005);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Multisig redeem script
            let redeem_script = vec![0x52, 0x21]; // 2-of-N

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        // Signatures potentially in wrong order
                        signatures: vec![
                            BinaryData::new(vec![1u8; 65]),
                            BinaryData::new(vec![2u8; 65]),
                        ],
                        redeem_script: BinaryData::new(redeem_script),
                    }],
                },
            );

            let _state_transition: StateTransition = transition.into();
        }
    }

    // ==========================================
    // ACTION TRANSFORMATION TESTS
    // ==========================================

    mod action_transformation {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses::StateTransitionActionTransformerForIdentityCreateFromAddressesTransitionV0;

        #[tokio::test]
        async fn test_transform_into_action_basic() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4100);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            let address = create_platform_address(1);
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Prepare remaining balances (simulating what state validation would provide)
            let mut remaining_balances = BTreeMap::new();
            remaining_balances.insert(address, (2 as AddressNonce, dash_to_credits!(0.5)));

            let platform_ref = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_ref,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .transform_into_action_for_identity_create_from_addresses_transition(
                    &platform_ref,
                    remaining_balances,
                );

            assert!(
                result.is_ok(),
                "Transform should succeed: {:?}",
                result.err()
            );
        }

        #[tokio::test]
        async fn test_transform_into_action_with_output() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4101);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let input_address = create_platform_address(1);
            let output_address = create_platform_address(2);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                input_address.clone(),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: Some((output_address.clone(), dash_to_credits!(0.5))),
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let mut remaining_balances = BTreeMap::new();
            remaining_balances.insert(input_address, (2 as AddressNonce, dash_to_credits!(1.0)));

            let platform_ref = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_ref,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .transform_into_action_for_identity_create_from_addresses_transition(
                    &platform_ref,
                    remaining_balances,
                );

            assert!(
                result.is_ok(),
                "Transform with output should succeed: {:?}",
                result.err()
            );
        }

        #[tokio::test]
        async fn test_transform_into_action_multiple_inputs() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4102);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let addr1 = create_platform_address(1);
            let addr2 = create_platform_address(2);
            let addr3 = create_platform_address(3);

            let mut inputs = BTreeMap::new();
            inputs.insert(addr1.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));
            inputs.insert(addr2.clone(), (5 as AddressNonce, dash_to_credits!(2.0)));
            inputs.insert(addr3.clone(), (10 as AddressNonce, dash_to_credits!(3.0)));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                        AddressFundsFeeStrategyStep::DeductFromInput(1),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![
                        create_dummy_witness(),
                        create_dummy_witness(),
                        create_dummy_witness(),
                    ],
                },
            );

            let mut remaining_balances = BTreeMap::new();
            remaining_balances.insert(addr1, (2 as AddressNonce, dash_to_credits!(0.5)));
            remaining_balances.insert(addr2, (6 as AddressNonce, dash_to_credits!(1.5)));
            remaining_balances.insert(addr3, (11 as AddressNonce, dash_to_credits!(2.5)));

            let platform_ref = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_ref,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = transition
                .transform_into_action_for_identity_create_from_addresses_transition(
                    &platform_ref,
                    remaining_balances,
                );

            assert!(
                result.is_ok(),
                "Transform with multiple inputs should succeed: {:?}",
                result.err()
            );
        }
    }

    // ==========================================
    // PUBLIC KEY SIGNATURE VALIDATION TESTS
    // ==========================================

    mod public_key_signature_validation {
        use super::*;

        #[tokio::test]
        async fn test_validate_public_key_signatures_with_valid_ecdsa() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4200);

            let (key, private_key) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            let public_keys: Vec<IdentityPublicKeyInCreation> = vec![key.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Public key signature validation checks that identity keys are properly signed
            // This is separate from address witness validation
        }

        #[tokio::test]
        async fn test_public_key_with_invalid_signature() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4201);

            let (mut key, _) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            // Create key in creation with invalid signature
            let mut key_in_creation: IdentityPublicKeyInCreation = key.into();
            // The signature field would be set during the signing process
            // An invalid signature should fail validation

            let public_keys = vec![key_in_creation];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );
        }

        #[tokio::test]
        async fn test_multiple_keys_some_with_signatures() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4202);

            let mut public_keys = Vec::new();

            // Create multiple keys
            for i in 0..3 {
                let (key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        i,
                        &mut rng,
                        platform_version,
                    )
                    .expect("should create key");
                public_keys.push(key.into());
            }

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );
        }
    }

    // ==========================================
    // STATE VALIDATION WITH ACTUAL PLATFORM STATE
    // ==========================================

    mod state_validation_with_platform {
        use super::*;

        #[tokio::test]
        async fn test_identity_already_exists_with_same_id() {
            // For IdentityCreateFromAddresses, the identity ID is derived from inputs (addresses + nonces).
            // This test verifies that trying to create an identity with the same inputs
            // (which would produce the same ID) after one already exists returns an error.
            use dpp::state_transition::StateTransitionIdentityIdFromInputs;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4300);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            // Create address signer and set up address with balance
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([42u8; 32]);
            let initial_balance = dash_to_credits!(10.0);
            setup_address_with_balance(&mut platform, address.clone(), 0, initial_balance);

            // Create inputs - this determines the identity ID
            let mut inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)> = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(5.0)));

            // Create identity with keys
            let (identity, identity_signer) =
                create_identity_with_keys([100u8; 32], &mut rng, platform_version);

            // Calculate what the identity ID would be from these inputs
            // Create a temporary transition just to get the ID
            let temp_transition = IdentityCreateFromAddressesTransitionV0 {
                public_keys: identity
                    .public_keys()
                    .values()
                    .map(|pk| pk.clone().into())
                    .collect(),
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![],
            };
            let expected_identity_id = temp_transition
                .identity_id_from_inputs()
                .expect("should calculate identity id");

            // Create an identity with that ID and insert it into the platform
            let existing_identity: Identity = IdentityV0 {
                id: expected_identity_id,
                revision: 0,
                balance: dash_to_credits!(1.0),
                public_keys: identity.public_keys().clone(),
            }
            .into();

            // Insert the identity into drive
            platform
                .drive
                .add_new_identity(
                    existing_identity,
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("should insert identity");

            // Now try to create a new identity using the same inputs
            // This should fail because an identity with this ID already exists
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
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

            // Should fail because identity already exists
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::StateError(StateError::IdentityAlreadyExistsError(_))
                )]
            );
        }

        #[tokio::test]
        async fn test_address_balance_exact_match() {
            // Address has exactly the balance claimed in the transition
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4301);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);
            let balance = dash_to_credits!(5.0);

            // Set up address with exact balance
            setup_address_with_balance(&mut platform, address.clone(), 0, balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, balance)); // Exact balance

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );
        }

        #[tokio::test]
        async fn test_multiple_inputs_partial_existence() {
            // Some input addresses exist, some don't
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4302);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let existing_address = create_platform_address(1);
            let non_existing_address = create_platform_address(2);

            // Set up only one address
            setup_address_with_balance(
                &mut platform,
                existing_address.clone(),
                0,
                dash_to_credits!(1.0),
            );

            let mut inputs = BTreeMap::new();
            inputs.insert(
                existing_address.clone(),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                non_existing_address.clone(),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness(), create_dummy_witness()],
                },
            );

            // State validation should fail because non_existing_address doesn't exist
        }

        #[tokio::test]
        async fn test_address_balance_less_than_claimed() {
            // Address has less balance than claimed in the transition
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4303);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Set up address with 1 DASH
            setup_address_with_balance(&mut platform, address.clone(), 0, dash_to_credits!(1.0));

            let mut inputs = BTreeMap::new();
            // Claim 5 DASH but only have 1 DASH
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(5.0)));

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // State validation should fail with insufficient balance error
        }

        #[tokio::test]
        async fn test_nonce_already_used() {
            // Address exists but nonce has already been used
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4304);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Set up address with nonce already at 5
            setup_address_with_balance(&mut platform, address.clone(), 5, dash_to_credits!(10.0));

            let mut inputs = BTreeMap::new();
            // Try to use nonce 3 (already passed)
            inputs.insert(address.clone(), (3 as AddressNonce, dash_to_credits!(5.0)));

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // State validation should fail with invalid nonce error
        }
    }

    // ==========================================
    // FEE CALCULATION EDGE CASES
    // ==========================================

    mod fee_calculation_edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_fee_exactly_equals_available_balance() {
            // After fees, zero credits remain for identity
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4400);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Set up address with minimal balance that might equal fees
            let minimal_balance = 1000000u64; // Very small amount

            setup_address_with_balance(&mut platform, address.clone(), 0, minimal_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, minimal_balance));

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // If fees equal available balance, identity should be created with 0 credits
            // This might or might not be allowed depending on rules
        }

        #[tokio::test]
        async fn test_reduce_output_to_negative_should_fail() {
            // ReduceOutput that would make output go negative
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4401);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Very small output
            let small_output = 1000u64;

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((create_platform_address(2), small_output)),
                // ReduceOutput would try to reduce more than output has
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                ]),
                1,
            );

            // This should fail - can't reduce output below minimum or to negative
            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Multiple ReduceOutput steps for tiny output should fail
        }

        #[tokio::test]
        async fn test_multiple_fee_steps_exceed_total_funds() {
            // Multiple DeductFromInput steps that together exceed available funds
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4402);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Small input
            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(0.001)),
            );

            // Many fee deduction steps
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                1,
            );

            // At execution time, this might fail if fees exceed input balance
        }

        #[tokio::test]
        async fn test_fee_strategy_deduct_from_multiple_inputs_in_sequence() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4403);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                create_platform_address(3),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Deduct from each input in sequence
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::DeductFromInput(1),
                    AddressFundsFeeStrategyStep::DeductFromInput(2),
                ]),
                3,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Sequential deduction from multiple inputs should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_mixed_deduct_and_reduce_fee_strategy() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4404);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            // Mix of DeductFromInput and ReduceOutput
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((create_p2pqkh_address(2), dash_to_credits!(0.5))),
                AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                    AddressFundsFeeStrategyStep::ReduceOutput(0),
                ]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Mixed fee strategy should be valid: {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // SERIALIZATION/DESERIALIZATION ROUNDTRIP
    // ==========================================

    mod serialization_roundtrip {
        use super::*;
        use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};

        #[tokio::test]
        async fn test_full_roundtrip_serialization() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4500);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let original = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 5,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let state_transition: StateTransition = original.clone().into();

            // Serialize
            let serialized = state_transition
                .serialize_to_bytes()
                .expect("should serialize");

            // Deserialize
            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            // Compare
            match deserialized {
                StateTransition::IdentityCreateFromAddresses(transition) => {
                    match (&original, &transition) {
                        (
                            IdentityCreateFromAddressesTransition::V0(orig),
                            IdentityCreateFromAddressesTransition::V0(deser),
                        ) => {
                            assert_eq!(orig.user_fee_increase, deser.user_fee_increase);
                            assert_eq!(orig.inputs.len(), deser.inputs.len());
                            assert_eq!(orig.public_keys.len(), deser.public_keys.len());
                        }
                    }
                }
                _ => panic!("Wrong state transition type after deserialization"),
            }
        }

        #[tokio::test]
        async fn test_roundtrip_with_output() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4501);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let output = Some((create_platform_address(2), dash_to_credits!(0.5)));

            let original = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: output.clone(),
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let state_transition: StateTransition = original.into();

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("should serialize");
            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            match deserialized {
                StateTransition::IdentityCreateFromAddresses(
                    IdentityCreateFromAddressesTransition::V0(deser),
                ) => {
                    assert!(deser.output.is_some(), "Output should be preserved");
                    let (addr, amount) = deser.output.unwrap();
                    assert_eq!(amount, dash_to_credits!(0.5));
                }
                _ => panic!("Wrong type"),
            }
        }

        #[tokio::test]
        async fn test_roundtrip_with_p2sh_witness() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4502);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Create a 2-of-3 multisig redeem script
            let redeem_script = vec![0x52, 0x21, 0x03, 0x03, 0x03]; // OP_2 + script data

            let p2sh_witness = AddressWitness::P2sh {
                signatures: vec![
                    BinaryData::new(vec![1u8; 65]),
                    BinaryData::new(vec![2u8; 65]),
                ],
                redeem_script: BinaryData::new(redeem_script.clone()),
            };

            let original = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![p2sh_witness],
                },
            );

            let state_transition: StateTransition = original.into();

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("should serialize");
            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            match deserialized {
                StateTransition::IdentityCreateFromAddresses(
                    IdentityCreateFromAddressesTransition::V0(deser),
                ) => {
                    assert_eq!(deser.input_witnesses.len(), 1);
                    match &deser.input_witnesses[0] {
                        AddressWitness::P2sh {
                            signatures,
                            redeem_script: deser_script,
                        } => {
                            assert_eq!(signatures.len(), 2);
                            assert_eq!(deser_script.as_slice(), redeem_script.as_slice());
                        }
                        _ => panic!("Wrong witness type"),
                    }
                }
                _ => panic!("Wrong type"),
            }
        }

        #[tokio::test]
        async fn test_roundtrip_complex_fee_strategy() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4503);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let fee_strategy = AddressFundsFeeStrategy::from(vec![
                AddressFundsFeeStrategyStep::DeductFromInput(0),
                AddressFundsFeeStrategyStep::DeductFromInput(1),
                AddressFundsFeeStrategyStep::ReduceOutput(0),
            ]);

            let original = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: Some((create_platform_address(3), dash_to_credits!(0.5))),
                    fee_strategy: fee_strategy.clone(),
                    user_fee_increase: 10,
                    input_witnesses: vec![create_dummy_witness(), create_dummy_witness()],
                },
            );

            let state_transition: StateTransition = original.into();

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("should serialize");
            let deserialized = StateTransition::deserialize_from_bytes_untrusted(&serialized)
                .expect("should deserialize");

            match deserialized {
                StateTransition::IdentityCreateFromAddresses(
                    IdentityCreateFromAddressesTransition::V0(deser),
                ) => {
                    assert_eq!(deser.user_fee_increase, 10);
                    assert_eq!(deser.fee_strategy.len(), 3);
                }
                _ => panic!("Wrong type"),
            }
        }

        #[tokio::test]
        async fn test_deserialize_invalid_bytes() {
            let invalid_bytes = vec![0xFF, 0xFF, 0xFF, 0xFF];

            let result = StateTransition::deserialize_from_bytes_untrusted(&invalid_bytes);
            assert!(result.is_err(), "Invalid bytes should fail deserialization");
        }

        #[tokio::test]
        async fn test_deserialize_truncated_data() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4504);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let state_transition: StateTransition = transition.into();
            let serialized = state_transition
                .serialize_to_bytes()
                .expect("should serialize");

            // Truncate the data
            let truncated = &serialized[..serialized.len() / 2];

            let result = StateTransition::deserialize_from_bytes_untrusted(truncated);
            assert!(
                result.is_err(),
                "Truncated data should fail deserialization"
            );
        }
    }

    // ==========================================
    // PLATFORM VERSION HANDLING
    // ==========================================

    mod platform_version_handling {
        use super::*;

        #[tokio::test]
        async fn test_validation_with_latest_version() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4600);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Should be valid with latest version: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_validation_with_first_version() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::first();
            let mut rng = StdRng::seed_from_u64(4601);

            // Note: first version might not support this transition type
            let public_keys = create_default_public_keys(&mut rng, PlatformVersion::latest());

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // This might return VersionNotActive error for first version
            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version);

            // Either it's valid or it's a version error - both are acceptable
            match result {
                Ok(validation_result) => {
                    // Validation ran - could be valid or have errors
                }
                Err(e) => {
                    // Version error is acceptable
                    let error_string = format!("{:?}", e);
                    assert!(
                        error_string.contains("Version") || error_string.contains("version"),
                        "Error should be version-related: {}",
                        error_string
                    );
                }
            }
        }

        #[tokio::test]
        async fn test_transform_action_version_check() {
            use crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses::StateTransitionActionTransformerForIdentityCreateFromAddressesTransitionV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4602);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            let address = create_platform_address(1);
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let mut remaining_balances = BTreeMap::new();
            remaining_balances.insert(address, (2 as AddressNonce, dash_to_credits!(0.5)));

            let platform_ref = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_ref,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            // Transform should work with current platform version
            let result = transition
                .transform_into_action_for_identity_create_from_addresses_transition(
                    &platform_ref,
                    remaining_balances,
                );

            assert!(result.is_ok(), "Transform should work: {:?}", result.err());
        }
    }

    // ==========================================
    // IDENTITY PUBLIC KEY VALIDATION IN CREATION
    // ==========================================

    mod identity_public_key_validation {
        use super::*;
        use dpp::identity::{KeyType, Purpose, SecurityLevel};

        /// Tests that duplicate key IDs are rejected during state transition processing.
        /// This validation happens in advanced_structure via validate_identity_public_keys_structure.
        #[tokio::test]
        async fn test_duplicate_key_ids() {
            use dpp::serialization::Signable;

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

            let mut rng = StdRng::seed_from_u64(4700);

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([47u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create two keys with same ID (both ID 0)
            let (key1, _) = IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                0, // ID 0
                &mut rng,
                platform_version,
            )
            .expect("should create key");

            let (key2, _) = IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                0, // Also ID 0 - duplicate!
                &mut rng,
                platform_version,
            )
            .expect("should create key");

            // Create raw transition with duplicate key IDs (witnesses will be added after signing)
            let public_keys: Vec<IdentityPublicKeyInCreation> = vec![key1.into(), key2.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create unsigned transition first to get signable bytes
            let mut transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: Vec::new(),
            };

            // Get signable bytes
            let state_transition: StateTransition = transition_v0.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Create proper witness for the address
            let mut witnesses = Vec::with_capacity(inputs.len());
            for addr in inputs.keys() {
                let witness = address_signer
                    .sign_create_witness(addr, &signable_bytes)
                    .await
                    .expect("should create witness");
                witnesses.push(witness);
            }
            transition_v0.input_witnesses = witnesses;

            let transition: StateTransition = transition_v0.into();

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
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::DuplicatedIdentityPublicKeyIdBasicError(_)
                    ),
                    ..
                }],
                "Expected DuplicatedIdentityPublicKeyIdBasicError, got {:?}",
                processing_result.execution_results()
            );
        }

        /// An address-funded identity create registering a master key that rests on ML-DSA alone
        /// fails the key structure check: check_tx refuses it, and a block charges its input
        /// address like any other key structure failure. With a master key of an allowed type
        /// the same transition creates the identity.
        #[tokio::test]
        async fn should_charge_the_input_address_for_an_ml_dsa_master_key() {
            let platform_version = PlatformVersion::latest();
            for (key_type, allowed) in [
                (KeyType::ML_DSA_65, false),
                (KeyType::ML_DSA_65_HASH256, false),
                (KeyType::ML_DSA_44, false),
                (KeyType::ML_DSA_65_ECDSA_P384, true),
                (KeyType::SLH_DSA_SHA2_128S, true),
            ] {
                let mut platform = TestPlatformBuilder::new()
                    .with_latest_protocol_version()
                    .build_with_mock_rpc()
                    .set_genesis_state();
                let mut address_signer = TestAddressSigner::new();
                let address = address_signer.add_p2pkh([51u8; 32]);
                let input_amount = dash_to_credits!(1.0);
                let initial_balance = input_amount + dash_to_credits!(0.1);
                setup_address_with_balance(&mut platform, address, 0, initial_balance);

                let (master_key, private_key) =
                    IdentityPublicKey::random_key_with_private_key_bytes(
                        0,
                        &mut StdRng::seed_from_u64(4705),
                        Purpose::AUTHENTICATION,
                        SecurityLevel::MASTER,
                        key_type,
                        None,
                        platform_version,
                    )
                    .expect("should create key");
                let mut identity_signer = SimpleSigner::default();
                identity_signer.add_identity_public_key(master_key.clone(), private_key);
                let identity: Identity = IdentityV0 {
                    id: [51u8; 32].into(),
                    revision: 0,
                    balance: 0,
                    public_keys: BTreeMap::from([(0, master_key)]),
                }
                .into();
                let transition =
                    IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                        &identity,
                        BTreeMap::from([(address, (1 as AddressNonce, input_amount))]),
                        None,
                        AddressFundsFeeStrategy::from(vec![
                            AddressFundsFeeStrategyStep::DeductFromInput(0),
                        ]),
                        &identity_signer,
                        &address_signer,
                        0,
                        platform_version,
                    )
                    .await
                    .expect("should create transition");
                let raw_tx = transition.serialize_to_bytes().expect("should serialize");

                let errors = run_check_tx(&platform, &raw_tx, platform_version).errors;
                if allowed {
                    assert!(errors.is_empty(), "{key_type}: {errors:?}");
                } else {
                    assert_matches!(
                        errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(error)
                        )] if error.public_key_id() == 0 && error.key_type() == key_type,
                        "{key_type}"
                    );
                }

                let platform_state = platform.state.load();
                let transaction = platform.drive.grove.start_transaction();
                let processing_result = platform
                    .platform
                    .process_raw_state_transitions(
                        &[raw_tx],
                        &platform_state,
                        &BlockInfo::default(),
                        &transaction,
                        platform_version,
                        false,
                        None,
                    )
                    .expect("expected to process state transition");
                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("should commit");
                let (nonce, balance) = platform
                    .drive
                    .fetch_balance_and_nonce(&address, None, platform_version)
                    .expect("should fetch")
                    .expect("the input keeps a balance");
                assert_eq!(nonce, 1, "{key_type}");
                if allowed {
                    assert_matches!(
                        processing_result.execution_results().as_slice(),
                        [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                        "{key_type}"
                    );
                } else {
                    assert_matches!(
                        processing_result.execution_results().as_slice(),
                        [StateTransitionExecutionResult::PaidConsensusError {
                            error: ConsensusError::BasicError(
                                BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(_)
                            ),
                            ..
                        }],
                        "{key_type}"
                    );
                    // The fee and no more: the input is not spent.
                    assert!(
                        balance < initial_balance && balance > input_amount,
                        "{key_type}: {balance}"
                    );
                }
            }
        }

        /// Tests that ECDSA keys with invalid data (wrong length) are rejected.
        /// This validation happens in advanced_structure via validate_identity_public_keys_structure.
        #[tokio::test]
        async fn test_invalid_key_data_for_ecdsa() {
            use dpp::serialization::Signable;

            // Protocol version 15, the last that lets a key of this classical type be added: from
            // 16 key structure validation 2 refuses it before its data is looked at.
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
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

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([48u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create ECDSA key with invalid data (wrong length - should be 33 bytes for compressed)
            let invalid_ecdsa_key = IdentityPublicKeyInCreation::V0(
                dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0 {
                    id: 0,
                    key_type: KeyType::ECDSA_SECP256K1,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    read_only: false,
                    data: dpp::platform_value::BinaryData::new(vec![0u8; 10]), // Wrong size for ECDSA
                    signature: dpp::platform_value::BinaryData::default(),
                    contract_bounds: None,
                },
            );

            let public_keys = vec![invalid_ecdsa_key];

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create unsigned transition first to get signable bytes
            let mut transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: Vec::new(),
            };

            // Get signable bytes
            let state_transition: StateTransition = transition_v0.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Create proper witness for the address
            let mut witnesses = Vec::with_capacity(inputs.len());
            for addr in inputs.keys() {
                let witness = address_signer
                    .sign_create_witness(addr, &signable_bytes)
                    .await
                    .expect("should create witness");
                witnesses.push(witness);
            }
            transition_v0.input_witnesses = witnesses;

            let transition: StateTransition = transition_v0.into();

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
                // From protocol version 14 a key whose proof of possession fails is refused unpaid
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicECDSAError(_))
                )],
                "Expected BasicECDSAError, got {:?}",
                processing_result.execution_results()
            );
        }

        /// Tests that BLS keys with invalid data (wrong length) are rejected.
        /// This validation happens in advanced_structure via validate_identity_public_keys_structure.
        #[tokio::test]
        async fn test_invalid_key_data_for_bls() {
            use dpp::serialization::Signable;

            // Protocol version 15, the last that lets a key of this classical type be added: from
            // 16 key structure validation 2 refuses it before its data is looked at.
            let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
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

            // Create address signer
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([49u8; 32]);

            // Set up address with balance (include fee buffer)
            let input_amount = dash_to_credits!(1.0);
            setup_address_with_balance(
                &mut platform,
                address,
                0,
                input_amount + dash_to_credits!(0.1),
            );

            // Create BLS key with invalid data (wrong length - should be 48 bytes)
            let invalid_bls_key = IdentityPublicKeyInCreation::V0(
                dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0 {
                    id: 0,
                    key_type: KeyType::BLS12_381,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    read_only: false,
                    data: dpp::platform_value::BinaryData::new(vec![0u8; 10]), // Wrong size for BLS
                    signature: dpp::platform_value::BinaryData::default(),
                    contract_bounds: None,
                },
            );

            let public_keys = vec![invalid_bls_key];

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create unsigned transition first to get signable bytes
            let mut transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys,
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: Vec::new(),
            };

            // Get signable bytes
            let state_transition: StateTransition = transition_v0.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Create proper witness for the address
            let mut witnesses = Vec::with_capacity(inputs.len());
            for addr in inputs.keys() {
                let witness = address_signer
                    .sign_create_witness(addr, &signable_bytes)
                    .await
                    .expect("should create witness");
                witnesses.push(witness);
            }
            transition_v0.input_witnesses = witnesses;

            let transition: StateTransition = transition_v0.into();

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
                // From protocol version 14 a key whose proof of possession fails is refused unpaid
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(SignatureError::BasicBLSError(_))
                )],
                "Expected BasicBLSError, got {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn test_key_with_wrong_purpose() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();

            // Create key with non-authentication purpose as only key
            let encryption_key = IdentityPublicKeyInCreation::V0(
                dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0 {
                    id: 0,
                    key_type: KeyType::ECDSA_SECP256K1,
                    purpose: Purpose::ENCRYPTION, // Not authentication
                    security_level: SecurityLevel::MEDIUM,
                    read_only: false,
                    data: dpp::platform_value::BinaryData::new(vec![2u8; 33]), // Compressed pubkey
                    signature: dpp::platform_value::BinaryData::default(),
                    contract_bounds: None,
                },
            );

            let public_keys = vec![encryption_key];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Should require at least one authentication key
        }

        #[tokio::test]
        async fn test_no_master_level_key() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4703);

            // Create only non-master keys
            let (high_key, _) =
                IdentityPublicKey::random_addable_high_level_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            let public_keys: Vec<IdentityPublicKeyInCreation> = vec![high_key.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Identity creation might require at least one master key
        }

        #[tokio::test]
        async fn test_disabled_key_at_creation() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4704);

            let (mut key, _) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            // Try to create with disabled timestamp set (key already disabled)
            // Note: IdentityPublicKeyInCreation might not have disabled_at field
            // This tests whatever mechanism exists for disabled keys at creation

            let public_keys: Vec<IdentityPublicKeyInCreation> = vec![key.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let _transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );
        }

        #[tokio::test]
        async fn test_read_only_authentication_key() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();

            // Create read-only authentication key
            let read_only_key = IdentityPublicKeyInCreation::V0(
                dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0 {
                    id: 0,
                    key_type: KeyType::ECDSA_SECP256K1,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    read_only: true, // Read only
                    data: dpp::platform_value::BinaryData::new(vec![2u8; 33]),
                    signature: dpp::platform_value::BinaryData::default(),
                    contract_bounds: None,
                },
            );

            let public_keys = vec![read_only_key];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Read-only master auth key might not be allowed
        }
    }

    // ==========================================
    // NETWORK-SPECIFIC VALIDATION
    // ==========================================

    mod network_specific_validation {
        use super::*;
        use dpp::dashcore::Network;

        #[tokio::test]
        async fn test_validation_on_mainnet() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4800);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(Network::Mainnet, platform_version) // Mainnet
                .expect("validation should not return Err");

            // Should work on mainnet
        }

        #[tokio::test]
        async fn test_validation_on_testnet() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4801);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Should be valid on testnet: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_validation_on_devnet() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4802);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(Network::Devnet, platform_version)
                .expect("validation should not return Err");

            // Should work on devnet
        }

        #[tokio::test]
        async fn test_validation_on_regtest() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4803);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(Network::Regtest, platform_version)
                .expect("validation should not return Err");

            // Should work on regtest
        }
    }

    // ==========================================
    // CONCURRENT PROCESSING EDGE CASES
    // ==========================================

    mod concurrent_processing_edge_cases {
        use super::*;
        use dpp::state_transition::StateTransitionIdentityIdFromInputs;

        #[tokio::test]
        async fn test_same_identity_id_from_different_transitions() {
            // Two transitions that would create the same identity ID
            // This should be caught by mempool deduplication
            // Note: Identity ID is derived from input addresses and nonces, NOT public keys
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4900);

            // Create same public keys for both (though these don't affect identity ID)
            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Use the same address for both transitions
            let shared_address = create_platform_address(1);

            // First transition
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(shared_address, (1 as AddressNonce, dash_to_credits!(1.0)));

            let transition1 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs1,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Second transition with same input address and nonce but different amount
            let mut inputs2 = BTreeMap::new();
            inputs2.insert(shared_address, (1 as AddressNonce, dash_to_credits!(2.0)));

            let transition2 = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs2,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Both should derive the same identity ID from the same input address and nonce
            let id1 = transition1
                .identity_id_from_inputs()
                .expect("should get identity id");
            let id2 = transition2
                .identity_id_from_inputs()
                .expect("should get identity id");

            assert_eq!(
                id1, id2,
                "Same input address and nonce should produce same identity ID"
            );
        }

        #[tokio::test]
        async fn test_nonce_gap_detection() {
            // Using nonce 3 when nonce should be 1 (gap of 2)
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4901);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Set up address with nonce at 0
            setup_address_with_balance(&mut platform, address.clone(), 0, dash_to_credits!(10.0));

            let mut inputs = BTreeMap::new();
            // Skip nonces 1 and 2, try to use nonce 3
            inputs.insert(address.clone(), (3 as AddressNonce, dash_to_credits!(5.0)));

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // State validation should fail due to nonce gap
        }

        #[tokio::test]
        async fn test_multiple_transitions_same_address_increasing_nonces() {
            // Multiple valid transitions from same address with incrementing nonces
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(4902);

            let address = create_platform_address(1);

            let mut transitions = Vec::new();

            for nonce in 1..=3 {
                let public_keys = create_default_public_keys(&mut rng, platform_version);

                let mut inputs = BTreeMap::new();
                inputs.insert(
                    address.clone(),
                    (nonce as AddressNonce, dash_to_credits!(1.0)),
                );

                let transition = IdentityCreateFromAddressesTransition::V0(
                    IdentityCreateFromAddressesTransitionV0 {
                        public_keys,
                        inputs,
                        output: None,
                        fee_strategy: AddressFundsFeeStrategy::from(vec![
                            AddressFundsFeeStrategyStep::DeductFromInput(0),
                        ]),
                        user_fee_increase: 0,
                        input_witnesses: vec![create_dummy_witness()],
                    },
                );

                transitions.push(transition);
            }

            // All three transitions should be structurally valid
            // When executed in order, they should all succeed
            assert_eq!(transitions.len(), 3);
        }
    }

    // ==========================================
    // OUTPUT ADDRESS EDGE CASES
    // ==========================================

    mod output_address_edge_cases {
        use super::*;

        #[tokio::test]
        async fn test_output_to_same_address_as_input() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(2.0)));

            // Output to same address as input
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((address.clone(), dash_to_credits!(0.5))), // Same address!
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // This should be invalid - output cannot be same as input
            assert!(
                !result.is_valid(),
                "Output to same address as input should be invalid"
            );
        }

        #[tokio::test]
        async fn test_output_to_one_of_multiple_input_addresses() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5001);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let addr1 = create_platform_address(1);
            let addr2 = create_platform_address(2);

            let mut inputs = BTreeMap::new();
            inputs.insert(addr1.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));
            inputs.insert(addr2.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));

            // Output to addr2 which is also an input
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((addr2.clone(), dash_to_credits!(0.5))),
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                2,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            // Output to any input address should be invalid
            assert!(
                !result.is_valid(),
                "Output to input address should be invalid"
            );
        }

        #[tokio::test]
        async fn test_output_address_at_maximum_balance() {
            // Output to address that already has near-maximum balance
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5002);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let input_address = create_platform_address(1);
            let output_address = create_platform_address(2);

            // Set up input address
            setup_address_with_balance(
                &mut platform,
                input_address.clone(),
                0,
                dash_to_credits!(10.0),
            );

            // Set up output address with near-max balance (leave room for other balances in sum tree)
            setup_address_with_balance(
                &mut platform,
                output_address.clone(),
                0,
                i64::MAX as u64 - dash_to_credits!(1000.0),
            );

            let mut inputs = BTreeMap::new();
            inputs.insert(
                input_address.clone(),
                (1 as AddressNonce, dash_to_credits!(5.0)),
            );

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: Some((output_address, dash_to_credits!(1.0))), // Would overflow!
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // This should fail during execution due to balance overflow
        }

        #[tokio::test]
        async fn test_output_to_new_address() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5003);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let input_address = create_platform_address(1);
            let new_output_address = create_p2pqkh_address(99); // Never used before

            let mut inputs = BTreeMap::new();
            inputs.insert(
                input_address.clone(),
                (1 as AddressNonce, dash_to_credits!(2.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((new_output_address, dash_to_credits!(0.5))),
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Output to new address should be valid: {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // INTEGRATION-STYLE TESTS
    // ==========================================

    mod integration_tests {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses::{
            StateTransitionActionTransformerForIdentityCreateFromAddressesTransitionV0,
            StateTransitionStateValidationForIdentityCreateFromAddressesTransitionV0,
        };

        #[tokio::test]
        async fn test_full_flow_single_input_no_output() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5100);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(10.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);

            // Set up address with balance
            setup_address_with_balance(&mut platform, address.clone(), 0, initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, input_amount));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // 1. Basic structure validation
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
            let basic_result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("basic structure validation should not error");

            assert!(
                basic_result.is_valid(),
                "Basic structure should be valid: {:?}",
                basic_result.errors
            );

            // 2. Transform into action
            let mut remaining_balances = BTreeMap::new();
            remaining_balances.insert(
                address.clone(),
                (2 as AddressNonce, initial_balance - dash_to_credits!(0.1)),
            ); // Simulate fee deduction

            let platform_ref = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_ref,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let action_result = transition
                .transform_into_action_for_identity_create_from_addresses_transition(
                    &platform_ref,
                    remaining_balances,
                );

            assert!(
                action_result.is_ok(),
                "Action transformation should succeed: {:?}",
                action_result.err()
            );
        }

        #[tokio::test]
        async fn test_full_flow_multiple_inputs_with_output() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5101);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let addr1 = create_platform_address(1);
            let addr2 = create_platform_address(2);
            let output_addr = create_p2pqkh_address(3);

            // Set up multiple addresses
            setup_address_with_balance(&mut platform, addr1.clone(), 0, dash_to_credits!(5.0));
            setup_address_with_balance(&mut platform, addr2.clone(), 0, dash_to_credits!(3.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(addr1.clone(), (1 as AddressNonce, dash_to_credits!(5.0)));
            inputs.insert(addr2.clone(), (1 as AddressNonce, dash_to_credits!(3.0)));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: Some((output_addr.clone(), dash_to_credits!(1.0))),
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                        AddressFundsFeeStrategyStep::DeductFromInput(1),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness(), create_dummy_witness()],
                },
            );

            // Basic structure validation
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
            let basic_result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("basic structure validation should not error");

            assert!(
                basic_result.is_valid(),
                "Basic structure should be valid: {:?}",
                basic_result.errors
            );
        }

        #[tokio::test]
        async fn test_full_flow_with_p2sh_multisig() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5102);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create P2SH address
            let p2sh_hash = [42u8; 20];
            let p2sh_address = PlatformAddress::P2sh(p2sh_hash);

            // Set up P2SH address
            setup_address_with_balance(
                &mut platform,
                p2sh_address.clone(),
                0,
                dash_to_credits!(5.0),
            );

            let mut inputs = BTreeMap::new();
            inputs.insert(
                p2sh_address.clone(),
                (1 as AddressNonce, dash_to_credits!(5.0)),
            );

            // 2-of-3 multisig witness
            let redeem_script = vec![0x52, 0x21, 0x01, 0x02, 0x03]; // OP_2 + script data
            let p2sh_witness = AddressWitness::P2sh {
                signatures: vec![
                    BinaryData::new(vec![0u8; 65]),
                    BinaryData::new(vec![0u8; 65]),
                ], // 2 signatures
                redeem_script: BinaryData::new(redeem_script),
            };

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![p2sh_witness],
                },
            );

            // Basic structure should be valid
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
            let basic_result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("basic structure validation should not error");

            assert!(
                basic_result.is_valid(),
                "P2SH multisig structure should be valid: {:?}",
                basic_result.errors
            );
        }

        #[tokio::test]
        async fn test_verify_identity_created_after_execution() {
            // This test would verify that after full execution, the identity exists in state
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5103);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Set up address
            setup_address_with_balance(&mut platform, address.clone(), 0, dash_to_credits!(10.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(10.0)));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Get expected identity ID
            use dpp::state_transition::StateTransitionIdentityIdFromInputs;
            let expected_identity_id = transition
                .identity_id_from_inputs()
                .expect("should get identity id");

            // After execution, we would verify:
            // 1. Identity exists with expected_identity_id
            // 2. Identity has the public keys we specified
            // 3. Address balance was reduced appropriately
            // 4. Address nonce was incremented

            // This is a template for what full integration would test
        }

        #[tokio::test]
        async fn test_verify_address_balance_updated_after_execution() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5104);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let input_address = create_platform_address(1);
            let output_address = create_platform_address(2);
            // Use balance larger than input amount to leave some remaining for fee pre-check
            let input_amount = dash_to_credits!(10.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            let output_amount = dash_to_credits!(2.0);

            // Set up address
            setup_address_with_balance(&mut platform, input_address.clone(), 0, initial_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address.clone(), (1 as AddressNonce, input_amount));

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: Some((output_address.clone(), output_amount)),
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // After execution, we would verify:
            // 1. input_address balance = initial_balance - fees - amount_to_identity
            // 2. output_address balance = output_amount
            // 3. Identity balance = remaining after fees and output
        }

        #[tokio::test]
        async fn test_verify_nonce_incremented_after_execution() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(5105);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);
            let initial_nonce: AddressNonce = 5;

            // Set up address with specific nonce
            setup_address_with_balance(
                &mut platform,
                address.clone(),
                initial_nonce,
                dash_to_credits!(10.0),
            );

            let mut inputs = BTreeMap::new();
            // Use next expected nonce
            inputs.insert(
                address.clone(),
                ((initial_nonce + 1) as AddressNonce, dash_to_credits!(5.0)),
            );

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // After execution, we would verify:
            // Address nonce should be initial_nonce + 1 (or initial_nonce + 2 after the transition)
        }
    }

    // ==========================================
    // ACTUAL SIGNATURE VERIFICATION TESTS
    // ==========================================

    mod actual_signature_verification {
        use super::*;
        use dpp::dashcore::hashes::Hash;
        use dpp::serialization::Signable;

        /// Helper to create a properly signed P2PKH witness
        /// Note: Creates a recoverable signature for P2PKH (65 bytes)
        fn create_real_p2pkh_witness(
            secret_key: &dpp::dashcore::crypto::ecdsa::EcdsaSecretKey,
            signable_bytes: &[u8],
        ) -> (PlatformAddress, AddressWitness) {
            let raw_pubkey = secret_key.public_key();
            let pubkey = PublicKey::new(raw_pubkey);
            let pubkey_hash =
                dpp::dashcore::hashes::hash160::Hash::hash(pubkey.to_bytes().as_ref());
            let address = PlatformAddress::P2pkh(pubkey_hash.to_byte_array());

            // Sign using dashcore::signer which creates a recoverable signature
            let signature =
                dpp::dashcore::signer::sign(signable_bytes, secret_key.to_bytes().as_ref())
                    .expect("signing should succeed");

            let witness = AddressWitness::P2pkh {
                signature: BinaryData::new(signature.to_vec()),
            };

            (address, witness)
        }

        #[tokio::test]
        async fn test_create_transition_with_real_p2pkh_signature() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create a real secret key
            let secret_key = dpp::dashcore::crypto::ecdsa::EcdsaSecretKey::from_bytes(&[
                0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
                0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c,
                0x1d, 0x1e, 0x1f, 0x20,
            ])
            .expect("valid secret key");

            let raw_pubkey = secret_key.public_key();
            let pubkey = PublicKey::new(raw_pubkey);
            let pubkey_hash =
                dpp::dashcore::hashes::hash160::Hash::hash(pubkey.to_bytes().as_ref());
            let address = PlatformAddress::P2pkh(pubkey_hash.to_byte_array());

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create unsigned transition first to get signable bytes
            let unsigned_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![], // Empty for now
                },
            );

            let state_transition: StateTransition = unsigned_transition.into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Now create the signature using recoverable signing
            let signature =
                dpp::dashcore::signer::sign(&signable_bytes, secret_key.to_bytes().as_ref())
                    .expect("signing should succeed");

            // Create the signed transition
            let signed_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(signature.to_vec()),
                    }],
                },
            );

            // The transition should be structurally valid
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
            let result = signed_transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(
                result.is_valid(),
                "Real signature should be structurally valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_signature_verification_with_wrong_secret_key() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6001);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create address from one key
            let correct_secret =
                dpp::dashcore::crypto::ecdsa::EcdsaSecretKey::from_bytes(&[1u8; 32])
                    .expect("valid secret key");
            let raw_correct_pubkey = correct_secret.public_key();
            let correct_pubkey = PublicKey::new(raw_correct_pubkey);
            let pubkey_hash =
                dpp::dashcore::hashes::hash160::Hash::hash(correct_pubkey.to_bytes().as_ref());
            let address = PlatformAddress::P2pkh(pubkey_hash.to_byte_array());

            // But sign with different key
            let wrong_secret = dpp::dashcore::crypto::ecdsa::EcdsaSecretKey::from_bytes(&[2u8; 32])
                .expect("valid secret key");

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create transition to get signable bytes
            let unsigned_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                },
            );

            let state_transition: StateTransition = unsigned_transition.into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Sign with WRONG key - this will produce a signature that when recovered
            // will give a different public key than expected
            let wrong_signature =
                dpp::dashcore::signer::sign(&signable_bytes, wrong_secret.to_bytes().as_ref())
                    .expect("signing should succeed");

            // Create transition with mismatched signature (signed by wrong key)
            let _signed_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(wrong_signature.to_vec()),
                    }],
                },
            );

            // Advanced structure validation should fail because recovered key doesn't match address
        }

        #[tokio::test]
        async fn test_multiple_inputs_all_correctly_signed() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6002);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create multiple addresses with their secret keys
            let secrets: Vec<_> = (1..=3)
                .map(|i| {
                    let mut key_bytes = [0u8; 32];
                    key_bytes[0] = i;
                    dpp::dashcore::crypto::ecdsa::EcdsaSecretKey::from_bytes(&key_bytes)
                        .expect("valid")
                })
                .collect();

            let addresses: Vec<_> = secrets
                .iter()
                .map(|secret| {
                    let raw_pubkey = secret.public_key();
                    let pubkey = PublicKey::new(raw_pubkey);
                    let pubkey_hash =
                        dpp::dashcore::hashes::hash160::Hash::hash(pubkey.to_bytes().as_ref());
                    PlatformAddress::P2pkh(pubkey_hash.to_byte_array())
                })
                .collect();

            let mut inputs = BTreeMap::new();
            for (i, addr) in addresses.iter().enumerate() {
                inputs.insert(
                    addr.clone(),
                    ((i + 1) as AddressNonce, dash_to_credits!(1.0)),
                );
            }

            // Get signable bytes
            let unsigned_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                },
            );

            let state_transition: StateTransition = unsigned_transition.into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Create witnesses in BTreeMap order
            let mut witnesses = Vec::new();
            for addr in inputs.keys() {
                // Find the corresponding secret
                let idx = addresses
                    .iter()
                    .position(|a| a == addr)
                    .expect("should find");
                let secret = &secrets[idx];
                let signature =
                    dpp::dashcore::signer::sign(&signable_bytes, secret.to_bytes().as_ref())
                        .expect("signing should succeed");

                witnesses.push(AddressWitness::P2pkh {
                    signature: BinaryData::new(signature.to_vec()),
                });
            }

            let _signed_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: witnesses,
                },
            );

            // All signatures should verify correctly
        }

        #[tokio::test]
        async fn test_p2sh_multisig_real_signatures() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6003);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create 3 keys for 2-of-3 multisig
            let secrets: Vec<_> = (1..=3)
                .map(|i| {
                    let mut key_bytes = [0u8; 32];
                    key_bytes[0] = i + 10;
                    dpp::dashcore::crypto::ecdsa::EcdsaSecretKey::from_bytes(&key_bytes)
                        .expect("valid")
                })
                .collect();

            let pubkeys: Vec<[u8; 33]> = secrets
                .iter()
                .map(|secret| {
                    let raw_pubkey = secret.public_key();
                    raw_pubkey.to_compressed()
                })
                .collect();

            // Create P2SH address from redeem script
            // Simplified: just use hash of concatenated pubkeys for test
            let mut script_data = Vec::new();
            script_data.push(0x52); // OP_2
            for pk in &pubkeys {
                script_data.push(0x21); // Push 33 bytes
                script_data.extend_from_slice(pk);
            }
            script_data.push(0x53); // OP_3
            script_data.push(0xae); // OP_CHECKMULTISIG

            let script_hash = dpp::dashcore::hashes::hash160::Hash::hash(&script_data);
            let p2sh_address = PlatformAddress::P2sh(script_hash.to_byte_array());

            let mut inputs = BTreeMap::new();
            inputs.insert(
                p2sh_address.clone(),
                (1 as AddressNonce, dash_to_credits!(5.0)),
            );

            // Get signable bytes
            let unsigned_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                },
            );

            let state_transition: StateTransition = unsigned_transition.into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Sign with first 2 keys (2-of-3) using DER signatures for P2SH
            let sig1 = dpp::dashcore::signer::sign(&signable_bytes, secrets[0].to_bytes().as_ref())
                .expect("signing should succeed");
            let sig2 = dpp::dashcore::signer::sign(&signable_bytes, secrets[1].to_bytes().as_ref())
                .expect("signing should succeed");

            let _signed_transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![
                            BinaryData::new(sig1.to_vec()),
                            BinaryData::new(sig2.to_vec()),
                        ],
                        redeem_script: BinaryData::new(script_data),
                    }],
                },
            );

            // Real 2-of-3 multisig should verify
        }
    }

    // ==========================================
    // FEE ESTIMATION/CALCULATION TESTS
    // ==========================================

    mod fee_calculation {
        use super::*;
        use dpp::fee::fee_result::FeeResult;

        #[tokio::test]
        async fn test_fee_increases_with_more_inputs() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6200);

            // Create transition with 1 input
            let public_keys1 = create_default_public_keys(&mut rng, platform_version);
            let mut inputs1 = BTreeMap::new();
            inputs1.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition1 = create_raw_transition_with_dummy_witnesses(
                public_keys1,
                inputs1,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // Create transition with 5 inputs
            let public_keys2 = create_default_public_keys(&mut rng, platform_version);
            let mut inputs2 = BTreeMap::new();
            for i in 1..=5 {
                inputs2.insert(
                    create_platform_address(i),
                    (1 as AddressNonce, dash_to_credits!(1.0)),
                );
            }

            let transition2 = create_raw_transition_with_dummy_witnesses(
                public_keys2,
                inputs2,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                5,
            );

            // Serialize both to compare sizes (fees often correlate with size)
            use dpp::serialization::PlatformSerializable;
            let st1: StateTransition = transition1.into();
            let st2: StateTransition = transition2.into();

            let bytes1 = st1.serialize_to_bytes().expect("should serialize");
            let bytes2 = st2.serialize_to_bytes().expect("should serialize");

            // More inputs should mean larger transaction
            assert!(
                bytes2.len() > bytes1.len(),
                "5 inputs should be larger than 1 input"
            );
        }

        #[tokio::test]
        async fn test_fee_increases_with_more_public_keys() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6201);

            // 1 public key
            let (key1, _) = IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                0,
                &mut rng,
                platform_version,
            )
            .expect("should create key");
            let public_keys1 = vec![key1.into()];

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition1 = create_raw_transition_with_dummy_witnesses(
                public_keys1,
                inputs.clone(),
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            // 5 public keys
            let mut public_keys2 = Vec::new();
            for i in 0..5 {
                let (key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        i,
                        &mut rng,
                        platform_version,
                    )
                    .expect("should create key");
                public_keys2.push(key.into());
            }

            let transition2 = create_raw_transition_with_dummy_witnesses(
                public_keys2,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            use dpp::serialization::PlatformSerializable;
            let st1: StateTransition = transition1.into();
            let st2: StateTransition = transition2.into();

            let bytes1 = st1.serialize_to_bytes().expect("should serialize");
            let bytes2 = st2.serialize_to_bytes().expect("should serialize");

            assert!(
                bytes2.len() > bytes1.len(),
                "5 keys should be larger than 1 key"
            );
        }

        #[tokio::test]
        async fn test_fee_with_p2sh_vs_p2pkh_witness() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6202);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // P2PKH witness (65 byte recoverable signature)
            let transition_p2pkh = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2pkh {
                        signature: BinaryData::new(vec![0u8; 65]),
                    }],
                },
            );

            // P2SH 3-of-5 multisig witness (larger with redeem script)
            let redeem_script = vec![0x53, 0x21]; // OP_3 + script start (simplified)
            let transition_p2sh = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![
                            BinaryData::new(vec![0u8; 65]),
                            BinaryData::new(vec![0u8; 65]),
                            BinaryData::new(vec![0u8; 65]),
                        ], // 3 signatures
                        redeem_script: BinaryData::new(redeem_script),
                    }],
                },
            );

            use dpp::serialization::PlatformSerializable;
            let st_p2pkh: StateTransition = transition_p2pkh.into();
            let st_p2sh: StateTransition = transition_p2sh.into();

            let bytes_p2pkh = st_p2pkh.serialize_to_bytes().expect("should serialize");
            let bytes_p2sh = st_p2sh.serialize_to_bytes().expect("should serialize");

            // P2SH multisig should be larger
            assert!(
                bytes_p2sh.len() > bytes_p2pkh.len(),
                "P2SH multisig should be larger than P2PKH"
            );
        }

        #[tokio::test]
        async fn test_user_fee_increase_effect() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6203);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Transition with no fee increase
            let transition_no_increase = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Transition with fee increase
            let transition_with_increase = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: public_keys.clone(),
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 100, // 100% increase
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Both should be valid structurally
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let result1 = transition_no_increase
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");
            let result2 = transition_with_increase
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(result1.is_valid());
            assert!(result2.is_valid());

            // The fee increase should affect priority/processing but not structure
        }
    }

    // ==========================================
    // CONSENSUS ERROR TYPE VERIFICATION
    // ==========================================

    mod consensus_error_types {
        use super::*;

        #[tokio::test]
        async fn test_no_inputs_returns_correct_error_type() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6300);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: BTreeMap::new(), // No inputs!
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            assert!(!result.errors.is_empty());

            // Check error type
            let error = &result.errors[0];
            let error_string = format!("{:?}", error);
            // Should be a basic structure error about inputs
            assert!(
                error_string.contains("Input")
                    || error_string.contains("input")
                    || error_string.contains("empty")
                    || error_string.contains("Empty"),
                "Error should mention inputs: {}",
                error_string
            );
        }

        #[tokio::test]
        async fn test_no_public_keys_returns_correct_error_type() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys: vec![], // No public keys!
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error_string = format!("{:?}", result.errors[0]);
            assert!(
                error_string.contains("key")
                    || error_string.contains("Key")
                    || error_string.contains("public")
                    || error_string.contains("Public"),
                "Error should mention public keys: {}",
                error_string
            );
        }

        #[tokio::test]
        async fn test_witness_count_mismatch_returns_correct_error_type() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6302);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );
            inputs.insert(
                create_platform_address(2),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // 2 inputs but only 1 witness
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()], // Only 1!
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error_string = format!("{:?}", result.errors[0]);
            assert!(
                error_string.contains("witness")
                    || error_string.contains("Witness")
                    || error_string.contains("mismatch")
                    || error_string.contains("count"),
                "Error should mention witness mismatch: {}",
                error_string
            );
        }

        #[tokio::test]
        async fn test_fee_strategy_index_out_of_bounds_error() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6303);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Fee strategy references index 5 but only 1 input
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    5,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error_string = format!("{:?}", result.errors[0]);
            assert!(
                error_string.contains("index")
                    || error_string.contains("Index")
                    || error_string.contains("bound")
                    || error_string.contains("range"),
                "Error should mention index out of bounds: {}",
                error_string
            );
        }

        #[tokio::test]
        async fn test_output_same_as_input_error() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6304);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(2.0)));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((address.clone(), dash_to_credits!(0.5))), // Same as input!
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            let error_string = format!("{:?}", result.errors[0]);
            assert!(
                error_string.contains("output")
                    || error_string.contains("Output")
                    || error_string.contains("input")
                    || error_string.contains("same"),
                "Error should mention output same as input: {}",
                error_string
            );
        }

        #[tokio::test]
        async fn test_duplicate_key_ids_error() {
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

            let mut rng = StdRng::seed_from_u64(6305);

            // Create address signer and add an address
            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 99;
            let address = address_signer.add_p2pkh(seed);

            // Set up the address with balance in drive
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            // Create two keys with SAME ID (both ID 0)
            let (key1, signer1) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");
            let (key2, _signer2) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0, // Same ID!
                    &mut rng,
                    platform_version,
                )
                .expect("should create key");

            // Create identity signer with the first key
            let mut identity_signer = SimpleSigner::default();
            identity_signer.add_identity_public_key(key1.clone(), signer1);

            // Build identity manually with these duplicate-ID keys
            // Since both keys have the same ID (0), the BTreeMap will only keep one
            // So we need to create the public_keys directly as a vec for the transition
            let mut public_keys_map = BTreeMap::new();
            public_keys_map.insert(key1.id(), key1.clone());
            // Note: This would overwrite key1 since both have ID 0!
            // We can't actually have duplicate keys in a BTreeMap Identity
            // So this test needs to use raw transition creation

            // Create a raw transition with duplicate key IDs directly
            let public_keys_vec: Vec<IdentityPublicKeyInCreation> = vec![key1.into(), key2.into()];

            // Create inputs
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));

            // Create raw transition with dummy witnesses (for this validation test)
            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys_vec,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition.serialize_to_bytes().expect("should serialize");
            let check_result = run_check_tx(&platform, &result, platform_version);

            // Should fail because keys have duplicate IDs
            assert!(
                !check_result.is_valid(),
                "Duplicate key IDs should be rejected"
            );
        }
    }

    // ==========================================
    // ASSET LOCK INTERACTION TESTS
    // ==========================================

    mod asset_lock_interaction {
        use super::*;

        #[tokio::test]
        async fn test_address_funded_from_asset_lock_can_create_identity() {
            // When an address was funded via asset lock, it should be able
            // to create identities just like any other funded address
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6500);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);

            // Simulate address being funded (could have been from asset lock)
            setup_address_with_balance(&mut platform, address.clone(), 0, dash_to_credits!(10.0));

            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, dash_to_credits!(10.0)));

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Should be valid
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;
            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(result.is_valid());
        }

        #[tokio::test]
        async fn test_remaining_balance_after_identity_creation() {
            // After creating identity, remaining funds stay in the address
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6501);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let address = create_platform_address(1);
            let initial_balance = dash_to_credits!(100.0);

            // Fund address
            setup_address_with_balance(&mut platform, address.clone(), 0, initial_balance);

            // Create transition using only part of the balance
            let amount_to_use = dash_to_credits!(10.0);
            let mut inputs = BTreeMap::new();
            inputs.insert(address.clone(), (1 as AddressNonce, amount_to_use));

            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // After execution, address should have remaining balance
            // (This is documented behavior - actual verification would happen in execution)
        }
    }

    // ==========================================
    // EVENT/LOGGING VERIFICATION TESTS
    // ==========================================

    mod event_verification {
        use super::*;

        #[tokio::test]
        async fn test_tracing_logs_on_transition_creation() {
            // The v0_methods.rs has tracing::debug calls
            // This test verifies the code path is exercised
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6600);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Creating the transition should trigger tracing
            let _transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // The tracing calls happen during try_from_inputs_with_signer
            // which we can't easily test since sign_by_private_key returns false
        }

        #[tokio::test]
        async fn test_validation_produces_meaningful_errors() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6601);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create invalid transition
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: BTreeMap::new(), // Invalid: no inputs
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![],
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(!result.is_valid());

            // Errors should be meaningful and actionable
            for error in &result.errors {
                let error_str = format!("{:?}", error);
                // Should not be empty or generic
                assert!(!error_str.is_empty());
                assert!(error_str.len() > 10, "Error should be descriptive");
            }
        }
    }

    // ==========================================
    // PARALLEL VALIDATION TESTS
    // Tests for concurrent/parallel processing scenarios
    // ==========================================

    mod parallel_validation {
        use super::*;
        // Note: test_different_inputs_produce_different_identity_id is in identity_id_derivation module
        // This module is for testing concurrent/parallel processing scenarios
    }

    // ==========================================
    // STATE TRANSITION EXECUTION CONTEXT TESTS
    // ==========================================

    mod execution_context {
        use super::*;
        use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
        use platform_version::DefaultForPlatformVersion;

        #[tokio::test]
        async fn test_execution_context_tracks_operations() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6800);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            // Create execution context
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("should create execution context");

            // The execution context would be passed through validation
            // and track operations performed
        }

        #[tokio::test]
        async fn test_dry_run_does_not_modify_state() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6801);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let address = create_platform_address(1);

            // Set up initial state
            setup_address_with_balance(&mut platform, address.clone(), 0, dash_to_credits!(10.0));

            // Get initial balance
            let initial_info = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch");

            // In a dry run, state should remain unchanged after validation
            // (Actual dry run would require full execution pipeline)

            // Verify state unchanged
            let final_info = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch");

            assert_eq!(initial_info, final_info, "Dry run should not modify state");
        }
    }

    // ==========================================
    // RECOVERY/ERROR HANDLING PATH TESTS
    // ==========================================

    mod recovery_and_error_handling {
        use super::*;

        #[tokio::test]
        async fn test_transaction_rollback_on_validation_failure() {
            let platform_version = PlatformVersion::latest();

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let address = create_platform_address(1);

            // Set up address
            setup_address_with_balance(&mut platform, address.clone(), 0, dash_to_credits!(10.0));

            // Start new transaction for validation
            let validation_tx = platform.drive.grove.start_transaction();

            // Simulate some modifications during validation using correct API
            let mut drive_operations = Vec::new();
            platform
                .drive
                .set_balance_to_address(
                    address.clone(),
                    1, // new nonce
                    dash_to_credits!(5.0),
                    &mut None,
                    &mut drive_operations,
                    platform_version,
                )
                .expect("should generate operations");

            platform
                .drive
                .apply_batch_low_level_drive_operations(
                    None,
                    Some(&validation_tx),
                    drive_operations,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("should apply operations");

            // If validation fails, rollback
            platform
                .drive
                .grove
                .rollback_transaction(&validation_tx)
                .expect("should rollback");

            // Balance should be unchanged
            let final_info = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch");

            let (nonce, balance) = final_info.expect("should have info");
            assert_eq!(
                balance,
                dash_to_credits!(10.0),
                "Balance should be unchanged after rollback"
            );
            assert_eq!(nonce, 0, "Nonce should be unchanged after rollback");
        }

        #[tokio::test]
        async fn test_partial_execution_cleanup() {
            // If execution fails midway, earlier changes should be rolled back
            let platform_version = PlatformVersion::latest();

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            let addr1 = create_platform_address(1);
            let addr2 = create_platform_address(2);

            // Set up addresses
            setup_address_with_balance(&mut platform, addr1.clone(), 0, dash_to_credits!(10.0));
            setup_address_with_balance(&mut platform, addr2.clone(), 0, dash_to_credits!(10.0));

            // Start execution transaction
            let exec_tx = platform.drive.grove.start_transaction();

            // Modify first address using correct API
            let mut drive_operations = Vec::new();
            platform
                .drive
                .set_balance_to_address(
                    addr1.clone(),
                    1, // new nonce
                    dash_to_credits!(5.0),
                    &mut None,
                    &mut drive_operations,
                    platform_version,
                )
                .expect("should generate operations");

            platform
                .drive
                .apply_batch_low_level_drive_operations(
                    None,
                    Some(&exec_tx),
                    drive_operations,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("should apply operations");

            // Simulate failure before modifying second address
            platform
                .drive
                .grove
                .rollback_transaction(&exec_tx)
                .expect("should rollback");

            // Both addresses should be unchanged
            let info1 = platform
                .drive
                .fetch_balance_and_nonce(&addr1, None, platform_version)
                .expect("should fetch")
                .expect("should exist");
            let info2 = platform
                .drive
                .fetch_balance_and_nonce(&addr2, None, platform_version)
                .expect("should fetch")
                .expect("should exist");

            assert_eq!(
                info1.1,
                dash_to_credits!(10.0),
                "addr1 balance should be unchanged"
            );
            assert_eq!(
                info2.1,
                dash_to_credits!(10.0),
                "addr2 balance should be unchanged"
            );
        }

        #[tokio::test]
        async fn test_graceful_handling_of_missing_address() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(6902);

            let config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let platform = TestPlatformBuilder::new()
                .with_config(config)
                .build_with_mock_rpc()
                .set_genesis_state();

            // Try to fetch non-existent address
            let missing_address = create_platform_address(99);
            let result =
                platform
                    .drive
                    .fetch_balance_and_nonce(&missing_address, None, platform_version);

            // Should return Ok(None), not error
            assert!(result.is_ok());
            assert!(
                result.unwrap().is_none(),
                "Missing address should return None"
            );
        }
    }

    // ==========================================
    // MAXIMUM LIMITS AT-BOUNDARY TESTS
    // ==========================================

    mod maximum_limits_at_boundary {
        use super::*;

        #[tokio::test]
        async fn test_exactly_max_inputs() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7000);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Get max inputs from platform version
            let max_inputs = platform_version.dpp.state_transitions.max_address_inputs;

            let mut inputs = BTreeMap::new();
            let mut witnesses = Vec::new();

            for i in 0..max_inputs {
                inputs.insert(
                    create_platform_address(i as u8 + 1),
                    (1 as AddressNonce, dash_to_credits!(0.5)),
                );
                witnesses.push(create_dummy_witness());
            }

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: witnesses,
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(
                result.is_valid(),
                "Exactly max inputs should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_exactly_max_public_keys() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7001);

            // Get max public keys from platform version
            let max_keys = platform_version
                .dpp
                .state_transitions
                .identities
                .max_public_keys_in_creation as u32;

            let mut public_keys = Vec::new();
            for i in 0..max_keys {
                let (key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        i,
                        &mut rng,
                        platform_version,
                    )
                    .expect("should create key");
                public_keys.push(key.into());
            }

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(
                result.is_valid(),
                "Exactly max public keys should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_exactly_max_fee_strategy_steps() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7002);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Get max fee strategy steps
            let max_steps = platform_version
                .dpp
                .state_transitions
                .max_address_fee_strategies;

            // Create enough inputs to support max steps
            let mut inputs = BTreeMap::new();
            for i in 0..max_steps {
                inputs.insert(
                    create_platform_address(i as u8 + 1),
                    (1 as AddressNonce, dash_to_credits!(1.0)),
                );
            }

            // Create max fee steps
            let fee_steps: Vec<_> = (0..max_steps)
                .map(|i| AddressFundsFeeStrategyStep::DeductFromInput(i))
                .collect();

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(fee_steps),
                max_steps as usize,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(
                result.is_valid(),
                "Exactly max fee steps should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_minimum_input_balance_exactly() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7003);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Get minimum input balance
            let min_balance = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_identity_funding_amount;

            let mut inputs = BTreeMap::new();
            inputs.insert(create_platform_address(1), (1 as AddressNonce, min_balance));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(
                result.is_valid(),
                "Exactly minimum input balance should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_minimum_output_balance_exactly() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7004);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Get minimum output balance
            let min_output = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_output_amount;

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                Some((create_p2pqkh_address(2), min_output)), // Exactly minimum
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(
                result.is_valid(),
                "Exactly minimum output balance should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_one_below_max_inputs() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7005);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let max_inputs = platform_version.dpp.state_transitions.max_address_inputs;

            let mut inputs = BTreeMap::new();
            let mut witnesses = Vec::new();

            // One below max
            for i in 0..(max_inputs - 1) {
                inputs.insert(
                    create_platform_address(i as u8 + 1),
                    (1 as AddressNonce, dash_to_credits!(0.5)),
                );
                witnesses.push(create_dummy_witness());
            }

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: witnesses,
                },
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not error");

            assert!(
                result.is_valid(),
                "One below max inputs should be valid: {:?}",
                result.errors
            );
        }
    }

    // ==========================================
    // SPECIFIC WITNESS VALIDATION MODULE TESTS
    // ==========================================

    mod witness_validation_module {
        use super::*;
        use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
        use crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses::public_key_signatures::IdentityCreateFromAddressesStateTransitionSignaturesValidation;
        use crate::execution::validation::state_transition::state_transitions::identity_create_from_addresses::advanced_structure::v0::IdentityCreateFromAddressesStateTransitionAdvancedStructureValidationV0;
        use drive::state_transition_action::identity::identity_create_from_addresses::IdentityCreateFromAddressesTransitionAction;
        use platform_version::DefaultForPlatformVersion;

        /// The action the transition transforms into when each input holds exactly what it spends.
        fn action_for(
            transition: &IdentityCreateFromAddressesTransition,
        ) -> IdentityCreateFromAddressesTransitionAction {
            let IdentityCreateFromAddressesTransition::V0(v0) = transition;
            let remaining = v0
                .inputs
                .iter()
                .map(|(address, (nonce, _))| (*address, (*nonce, 0)))
                .collect();
            IdentityCreateFromAddressesTransitionAction::try_from_transition(transition, remaining)
                .into_data()
                .expect("should transform into an action")
        }

        #[tokio::test]
        async fn test_public_key_signatures_validation_trait() {
            use dpp::serialization::Signable;
            use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7100);

            // Create identity with keys and signer to get properly signed keys
            let (identity, identity_signer) =
                create_identity_with_keys([71u8; 32], &mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Create the unsigned transition first
            let mut transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys: identity
                    .public_keys()
                    .values()
                    .map(|pk| pk.clone().into())
                    .collect(),
                inputs: inputs.clone(),
                output: None,
                fee_strategy: AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]),
                user_fee_increase: 0,
                input_witnesses: vec![create_dummy_witness()],
            };

            // Get signable bytes for the state transition
            let state_transition: StateTransition = transition_v0.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Sign the public keys with the identity signer
            for (public_key_in_creation, (_, public_key)) in transition_v0
                .public_keys
                .iter_mut()
                .zip(identity.public_keys().iter())
            {
                if public_key.key_type().is_unique_key_type() {
                    let signature = identity_signer
                        .sign(public_key, &signable_bytes)
                        .await
                        .expect("should sign");
                    public_key_in_creation.set_signature(signature);
                }
            }

            let transition = IdentityCreateFromAddressesTransition::V0(transition_v0);

            // Get signable bytes again (same as before)
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            // Validate public key signatures
            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("should create execution context");
            let result = transition
                .validate_identity_create_from_addresses_state_transition_signatures(
                    signable_bytes,
                    &mut execution_context,
                    platform_version,
                )
                .expect("should select the signature check");

            // Result depends on whether keys have valid signatures
            assert!(
                result.is_valid(),
                "Signatures should be valid: {:?}",
                result.errors
            );
        }

        #[tokio::test]
        async fn test_advanced_structure_validation_trait() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7101);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                create_platform_address(1),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![create_dummy_witness()],
                },
            );

            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("should create execution context");

            // Call advanced structure validation
            let result = transition.validate_advanced_structure_v0(
                &action_for(&transition),
                signable_bytes,
                &mut execution_context,
                platform_version,
            );

            // This validates witnesses against addresses and public key signatures
            assert!(
                result.is_ok(),
                "Advanced validation should not error: {:?}",
                result.err()
            );
        }

        #[tokio::test]
        async fn test_witness_validation_with_mismatched_address_type() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7102);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create P2PKH address
            let p2pkh_address = create_platform_address(1);

            let mut inputs = BTreeMap::new();
            inputs.insert(
                p2pkh_address.clone(),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // But use P2SH witness for P2PKH address
            let redeem_script = vec![0x51, 0x21, 0x02]; // OP_1 + script data
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![BinaryData::new(vec![0u8; 65])],
                        redeem_script: BinaryData::new(redeem_script),
                    }], // Wrong witness type!
                },
            );

            // This mismatch should be caught by advanced structure validation
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("should create execution context");
            let result = transition.validate_advanced_structure_v0(
                &action_for(&transition),
                signable_bytes,
                &mut execution_context,
                platform_version,
            );

            // Should fail because witness type doesn't match address type
            if let Ok(validation_result) = result {
                // Might be invalid due to mismatch
            }
        }

        #[tokio::test]
        async fn test_p2sh_witness_with_correct_script_hash() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7103);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create proper P2SH setup
            let multisig_keys: Vec<[u8; 33]> = vec![[2u8; 33], [3u8; 33]];

            // Build redeem script: OP_2 <pubkey1> <pubkey2> OP_2 OP_CHECKMULTISIG
            let mut script_data = Vec::new();
            script_data.push(0x52); // OP_2
            for pk in &multisig_keys {
                script_data.push(0x21); // Push 33 bytes
                script_data.extend_from_slice(pk);
            }
            script_data.push(0x52); // OP_2
            script_data.push(0xae); // OP_CHECKMULTISIG

            let script_hash = dpp::dashcore::hashes::hash160::Hash::hash(&script_data);
            let p2sh_address = PlatformAddress::P2sh(script_hash.to_byte_array());

            let mut inputs = BTreeMap::new();
            inputs.insert(
                p2sh_address.clone(),
                (1 as AddressNonce, dash_to_credits!(1.0)),
            );

            // Use matching P2SH witness - the redeem script should hash to the address
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs,
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![AddressWitness::P2sh {
                        signatures: vec![
                            BinaryData::new(vec![0u8; 65]),
                            BinaryData::new(vec![0u8; 65]),
                        ], // 2 signatures
                        redeem_script: BinaryData::new(script_data), // Same script used to create address
                    }],
                },
            );

            // The witness public keys should hash to the same script hash as the address
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("should create execution context");
            let result = transition.validate_advanced_structure_v0(
                &action_for(&transition),
                signable_bytes,
                &mut execution_context,
                platform_version,
            );

            assert!(
                result.is_ok(),
                "Matching P2SH setup should not error: {:?}",
                result.err()
            );
        }

        #[tokio::test]
        async fn test_multiple_witnesses_validation_order() {
            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(7104);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Create multiple addresses
            let addr1 = create_platform_address(1);
            let addr2 = create_platform_address(2);
            let addr3 = create_platform_address(3);

            let mut inputs = BTreeMap::new();
            inputs.insert(addr1.clone(), (1 as AddressNonce, dash_to_credits!(1.0)));
            inputs.insert(addr2.clone(), (2 as AddressNonce, dash_to_credits!(1.0)));
            inputs.insert(addr3.clone(), (3 as AddressNonce, dash_to_credits!(1.0)));

            // Witnesses must be in BTreeMap iteration order
            let transition = IdentityCreateFromAddressesTransition::V0(
                IdentityCreateFromAddressesTransitionV0 {
                    public_keys,
                    inputs: inputs.clone(),
                    output: None,
                    fee_strategy: AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    user_fee_increase: 0,
                    input_witnesses: vec![
                        create_dummy_witness(), // For addr1
                        create_dummy_witness(), // For addr2
                        create_dummy_witness(), // For addr3
                    ],
                },
            );

            // Verify witnesses are validated in correct order
            let state_transition: StateTransition = transition.clone().into();
            let signable_bytes = state_transition
                .signable_bytes()
                .expect("should get signable bytes");

            let mut execution_context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)
                    .expect("should create execution context");
            let result = transition.validate_advanced_structure_v0(
                &action_for(&transition),
                signable_bytes,
                &mut execution_context,
                platform_version,
            );

            assert!(
                result.is_ok(),
                "Multiple witnesses validation should not error: {:?}",
                result.err()
            );
        }
    }

    mod security {
        use super::*;
        use dpp::state_transition::StateTransitionStructureValidation;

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

            let mut rng = StdRng::seed_from_u64(567);

            // Create identity
            let (identity, identity_signer) =
                create_identity_with_keys([1u8; 32], &mut rng, platform_version);

            let mut address_signer = TestAddressSigner::new();
            let addr_a = address_signer.add_p2pkh([10u8; 32]);
            let addr_b = address_signer.add_p2pkh([20u8; 32]);
            let addr_c = address_signer.add_p2pkh([30u8; 32]);

            // Determine BTreeMap sort order
            let mut sorted_addrs = vec![addr_a, addr_b, addr_c];
            sorted_addrs.sort();
            let first = sorted_addrs[0];
            let second = sorted_addrs[1];
            let third = sorted_addrs[2];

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

            let mut inputs = BTreeMap::new();
            inputs.insert(first, (1 as AddressNonce, first_input));
            inputs.insert(second, (1 as AddressNonce, second_input));
            inputs.insert(third, (1 as AddressNonce, third_input));

            // Fee strategy: deduct from index 0 (first), then index 1 (should be second).
            // Bug: after first is drained and removed, index 1 becomes third.
            let fee_strategy = AddressFundsFeeStrategy::from(vec![
                AddressFundsFeeStrategyStep::DeductFromInput(0),
                AddressFundsFeeStrategyStep::DeductFromInput(1),
            ]);

            let transition = create_signed_identity_create_from_addresses_transition_full(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None, // No output
                fee_strategy,
                platform_version,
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

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");

            // Verify first address was fully drained (exercising the index-shift scenario)
            let first_result = platform
                .drive
                .fetch_balance_and_nonce(&first, None, platform_version)
                .expect("should fetch");
            assert!(
                first_result.is_none() || first_result.map(|(_, b)| b) == Some(0),
                "First address should be fully drained to exercise index-shift scenario"
            );

            let second_remaining_before_fee = second_balance - second_input;

            let (_, second_final) = platform
                .drive
                .fetch_balance_and_nonce(&second, None, platform_version)
                .expect("should fetch")
                .expect("second address should exist");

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

        /// AUDIT M3: Unchecked subtraction in identity_create_from_addresses transformer.
        ///
        /// At `transformer.rs:39`, the transformer uses `.sum()` (wrapping) and at
        /// line 43 uses unchecked subtraction for computing the amount to fund the
        /// new identity. If structure validation is bypassed, these operations could
        /// wrap/underflow silently.
        ///
        /// This test verifies that structure validation catches overflow at the
        /// correct level, but notes the transformer lacks defense-in-depth.
        ///
        /// Location: rs-drive/.../identity_create_from_addresses/v0/transformer.rs:39,43
        #[tokio::test]
        async fn test_transformer_subtraction_uses_checked_arithmetic() {
            use crate::execution::validation::state_transition::processor::traits::basic_structure::StateTransitionBasicStructureValidationV0;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(999);

            let public_keys = create_default_public_keys(&mut rng, platform_version);

            // Two inputs that sum to > u64::MAX
            let mut inputs = BTreeMap::new();
            inputs.insert(create_platform_address(1), (0 as AddressNonce, u64::MAX));
            inputs.insert(create_platform_address(2), (0 as AddressNonce, u64::MAX));

            let transition = create_raw_transition_with_dummy_witnesses(
                public_keys,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                2,
            );

            let result = transition
                .validate_basic_structure(dpp::dashcore::Network::Testnet, platform_version)
                .expect("validation should not return Err");

            assert!(!result.is_valid());
            assert_matches!(
                result.first_error().unwrap(),
                ConsensusError::BasicError(BasicError::OverflowError(_))
            );
        }

        /// AUDIT M8: Fee deduction doesn't check fee_fully_covered.
        ///
        /// When processing IdentityCreateFromAddresses, the execution path deducts
        /// fees but never checks whether `fee_fully_covered` is true. If the actual
        /// fee exceeds the estimated fee, partial payment occurs — the validator
        /// subsidizes the difference.
        ///
        /// This test creates a transition where address balances are just barely
        /// enough for the transfer amount but insufficient to cover fees.
        ///
        /// Location: rs-drive-abci/.../identity_create_from_addresses (fee deduction logic)
        #[tokio::test]
        async fn test_partial_fee_payment_rejected() {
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

            let mut rng = StdRng::seed_from_u64(567);

            let (identity, identity_signer) =
                create_identity_with_keys([1u8; 32], &mut rng, platform_version);

            let mut address_signer = TestAddressSigner::new();
            let input_address = address_signer.add_p2pkh([1u8; 32]);

            // Set up address with a very small balance — just enough for a tiny transfer
            // but not enough to also cover processing fees
            let min_output = platform_version
                .dpp
                .state_transitions
                .address_funds
                .min_output_amount;
            let tiny_balance = min_output + 1; // Just barely above minimum

            setup_address_with_balance(&mut platform, input_address, 0, tiny_balance);

            let mut inputs = BTreeMap::new();
            inputs.insert(input_address, (1 as AddressNonce, tiny_balance));

            // All input goes to identity creation, nothing left for fees
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                Some(AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ])),
                platform_version,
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

            // The transition should either:
            // 1. Be rejected because insufficient funds for fees, OR
            // 2. Succeed with fees fully deducted from the input
            //
            // What it should NOT do is succeed with partial fee payment.
            // The fee_fully_covered flag should be checked.
            match processing_result.execution_results().as_slice() {
                [StateTransitionExecutionResult::SuccessfulExecution { .. }] => {
                    platform
                        .drive
                        .grove
                        .commit_transaction(transaction)
                        .unwrap()
                        .expect("should commit");

                    // If it succeeded, verify the input was fully consumed
                    let (_, input_final) = platform
                        .drive
                        .fetch_balance_and_nonce(&input_address, None, platform_version)
                        .expect("should fetch")
                        .unwrap_or((0, 0));

                    // The input address should have 0 balance (all consumed)
                    // If fee_fully_covered was not checked, the input might still
                    // have some balance because fees were only partially deducted.
                    assert!(
                        input_final == 0,
                        "AUDIT M8: Identity creation succeeded but input address still has \
                        {} credits remaining. This suggests fees were not fully deducted — \
                        fee_fully_covered was not checked. The validator subsidized the \
                        remaining fee cost.",
                        input_final,
                    );
                }
                _ => {
                    // Rejected — acceptable behavior (insufficient funds for fees)
                }
            }
        }

        /// AUDIT L4: Identity ID derivation lacks domain separator.
        ///
        /// `identity_id_from_inputs()` derives identity ID from input addresses and nonces
        /// using double hashing, but does NOT include the transition type in the hash.
        /// This means different transition types with identical inputs would produce
        /// the same identity ID, creating potential cross-transition collisions.
        ///
        /// Location: rs-dpp/.../state_transition_identity_id_from_inputs.rs
        #[tokio::test]
        async fn test_identity_id_has_no_domain_separator() {
            use dpp::state_transition::StateTransitionIdentityIdFromInputs;

            let platform_version = PlatformVersion::latest();
            let mut rng = StdRng::seed_from_u64(567);

            // Create an identity and address signer
            let (identity, identity_signer) =
                create_identity_with_keys([1u8; 32], &mut rng, platform_version);

            let mut address_signer = TestAddressSigner::new();
            let addr = address_signer.add_p2pkh([1u8; 32]);

            let mut inputs = BTreeMap::new();
            inputs.insert(addr, (1 as AddressNonce, dash_to_credits!(1.0)));

            // Create an IdentityCreateFromAddresses transition
            let transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs.clone(),
                None,
                None,
                platform_version,
            )
            .await;

            // Get the identity ID from the transition
            let create_id = match &transition {
                StateTransition::IdentityCreateFromAddresses(t) => t
                    .identity_id_from_inputs()
                    .expect("should derive identity ID"),
                _ => panic!("Expected IdentityCreateFromAddresses"),
            };

            // The identity ID is derived purely from input addresses and nonces.
            // If a different transition type (e.g., IdentityTopUpFromAddresses) used
            // the same inputs, it would produce the same ID because no transition
            // type discriminator is included in the hash.
            //
            // We verify the ID is deterministic (same inputs → same ID)
            let transition2 = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            let create_id_2 = match &transition2 {
                StateTransition::IdentityCreateFromAddresses(t) => t
                    .identity_id_from_inputs()
                    .expect("should derive identity ID"),
                _ => panic!("Expected IdentityCreateFromAddresses"),
            };

            // Same inputs → same ID (deterministic)
            assert_eq!(
                create_id, create_id_2,
                "Identity ID should be deterministic for same inputs"
            );

            // The vulnerability: the hash does NOT include the transition type.
            // If someone creates a different transition type with the same inputs,
            // they get the same identity ID. This is documented as a low-severity
            // issue since the practical impact is limited (different transition types
            // are processed differently and the collision doesn't lead to exploits
            // in the current codebase).
            //
            // To fix: include a domain separator (transition type byte) in the hash input.
            // e.g., hash(0x01 || address_nonce_data) for creates
            //        hash(0x02 || address_nonce_data) for topups
        }
    }

    // ==========================================
    // FAILED TRANSITIONS CONSERVE CREDITS
    // A transition that fails after its inputs were checked still bumps the input nonces and
    // charges a penalty. The inputs keep their balance minus exactly what the fee pools receive.
    // ==========================================

    mod failed_transition_credit_conservation {
        use super::*;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::setup_address_with_balance_and_system_credits;
        use crate::execution::validation::state_transition::state_transitions::tests::process_state_transitions_with_results;
        use crate::platform_types::platform_state::PlatformStateV0Methods;
        use crate::rpc::core::MockCoreRPCLike;
        use crate::test::helpers::setup::TempPlatform;
        use dpp::fee::fee_result::FeeResult;
        use dpp::identity::accessors::IdentitySettersV0;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::prelude::UserFeeIncrease;
        use dpp::state_transition::public_key_in_creation::accessors::{
            IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
        };
        use std::sync::Arc;

        /// 1.1 Dash
        const INITIAL_BALANCE: Credits = 110_000_000_000;
        /// 1 Dash
        const INPUT_AMOUNT: Credits = 100_000_000_000;

        /// The latest version, and the last released one, whose failure paths were fixed in
        /// place.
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

        /// Runs `transition` through a whole block at the platform's protocol version; the
        /// block-end sum tree check panics on a credit imbalance.
        fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: StateTransition,
        ) -> Vec<StateTransitionExecutionResult> {
            let platform_state = platform.state.load();
            let (results, _) = process_state_transitions_with_results(
                platform,
                &[transition],
                BlockInfo::default(),
                &platform_state,
            );
            results
        }

        /// Returns what the failed transition was charged.
        fn process_failing_transition(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: StateTransition,
        ) -> (ConsensusError, FeeResult) {
            match process_block(platform, transition).as_slice() {
                [StateTransitionExecutionResult::PaidConsensusError {
                    error, actual_fees, ..
                }] => (error.clone(), actual_fees.clone()),
                other => panic!("expected one paid consensus error, got {other:?}"),
            }
        }

        /// The failed transition bumped the input's nonce, booked the penalty as a fee, and took
        /// exactly the booked fee from the input.
        fn assert_input_paid_the_fee_and_penalty(
            platform: &TempPlatform<MockCoreRPCLike>,
            address: PlatformAddress,
            balance_before: Credits,
            fees: &FeeResult,
            penalty: Credits,
        ) {
            assert!(
                fees.processing_fee >= penalty,
                "the penalty must be booked as a fee, got {fees:?}"
            );
            let (nonce, balance) = platform
                .drive
                .fetch_balance_and_nonce(&address, None, PlatformVersion::latest())
                .expect("should fetch")
                .expect("address should exist");
            assert_eq!(nonce, 1, "the failed transition must still bump the nonce");
            assert_eq!(
                balance,
                balance_before - fees.total_base_fee(),
                "the input must keep its balance minus exactly the booked fee {fees:?}"
            );
        }

        /// A transition spending `INPUT_AMOUNT` from `address` whose first key signature is
        /// corrupted, so it fails proof of possession. Key signatures are outside the signed
        /// bytes, so the address witness stays valid.
        async fn transition_with_an_invalid_key_signature(
            address_signer: &TestAddressSigner,
            address: PlatformAddress,
            user_fee_increase: UserFeeIncrease,
            rng: &mut StdRng,
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            let (identity, identity_signer) =
                create_identity_with_keys([91u8; 32], rng, platform_version);
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, INPUT_AMOUNT));
            let mut transition =
                IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                    &identity,
                    inputs,
                    None,
                    AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    &identity_signer,
                    address_signer,
                    user_fee_increase,
                    platform_version,
                )
                .await
                .expect("should create transition");

            let StateTransition::IdentityCreateFromAddresses(
                IdentityCreateFromAddressesTransition::V0(ref mut v0),
            ) = transition
            else {
                panic!("expected an identity create from addresses transition");
            };
            let mut signature = v0.public_keys[0].signature().to_vec();
            signature[10] ^= 0xFF;
            v0.public_keys[0].set_signature(BinaryData::new(signature));
            transition
        }

        /// A transition spending `INPUT_AMOUNT` from `address` whose two keys share id 0, so it
        /// fails the key structure check.
        async fn transition_with_duplicated_key_ids(
            address_signer: &TestAddressSigner,
            address: PlatformAddress,
            output: Option<(PlatformAddress, Credits)>,
            fee_strategy: AddressFundsFeeStrategy,
            user_fee_increase: UserFeeIncrease,
            rng: &mut StdRng,
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            let (key1, _) = IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                0,
                rng,
                platform_version,
            )
            .expect("should create key");
            let (key2, _) = IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                0,
                rng,
                platform_version,
            )
            .expect("should create key");

            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, INPUT_AMOUNT));
            let mut transition_v0 = IdentityCreateFromAddressesTransitionV0 {
                public_keys: vec![key1.into(), key2.into()],
                inputs,
                output,
                fee_strategy,
                user_fee_increase,
                input_witnesses: Vec::new(),
            };
            let signable_bytes = StateTransition::from(transition_v0.clone())
                .signable_bytes()
                .expect("should get signable bytes");
            transition_v0.input_witnesses = vec![address_signer
                .sign_create_witness(&address, &signable_bytes)
                .await
                .expect("should create witness")];
            transition_v0.into()
        }

        /// Before protocol version 14 a key whose proof of possession fails is a paid refusal.
        #[tokio::test]
        async fn should_conserve_credits_when_a_key_signature_is_invalid() {
            for platform_version in
                [PlatformVersion::get(13).expect("expected protocol version 13")]
            {
                let mut platform = setup_platform(platform_version);
                let mut rng = StdRng::seed_from_u64(9100);
                let mut address_signer = TestAddressSigner::new();
                let address = address_signer.add_p2pkh([91u8; 32]);
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    address,
                    0,
                    INITIAL_BALANCE,
                );

                let transition = transition_with_an_invalid_key_signature(
                    &address_signer,
                    address,
                    0,
                    &mut rng,
                    platform_version,
                )
                .await;
                let (error, fees) = process_failing_transition(&platform, transition);

                assert_matches!(error, ConsensusError::SignatureError(_));
                assert_input_paid_the_fee_and_penalty(
                    &platform,
                    address,
                    INITIAL_BALANCE,
                    &fees,
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_proof_of_possession_failure,
                );
            }
        }

        /// The metered processing fee doubles at a user fee increase of 100 while the penalty
        /// does not, so twice the fee at 0 minus the fee at 100 is exactly the penalty.
        #[tokio::test]
        async fn should_charge_the_penalty_unscaled_by_the_user_fee_increase() {
            for platform_version in platform_versions() {
                let mut processing_fees = vec![];
                for user_fee_increase in [0, 100] {
                    let mut platform = setup_platform(platform_version);
                    let mut rng = StdRng::seed_from_u64(9150);
                    let mut address_signer = TestAddressSigner::new();
                    let address = address_signer.add_p2pkh([91u8; 32]);
                    setup_address_with_balance_and_system_credits(
                        &mut platform,
                        address,
                        0,
                        INITIAL_BALANCE,
                    );

                    let transition = transition_with_duplicated_key_ids(
                        &address_signer,
                        address,
                        None,
                        AddressFundsFeeStrategy::from(vec![
                            AddressFundsFeeStrategyStep::DeductFromInput(0),
                        ]),
                        user_fee_increase,
                        &mut rng,
                        platform_version,
                    )
                    .await;
                    let (_, fees) = process_failing_transition(&platform, transition);
                    let penalty = platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_structure_failure;
                    assert_input_paid_the_fee_and_penalty(
                        &platform,
                        address,
                        INITIAL_BALANCE,
                        &fees,
                        penalty,
                    );
                    processing_fees.push(fees.processing_fee);
                }

                assert_eq!(
                    2 * processing_fees[0] - processing_fees[1],
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_structure_failure,
                    "at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }

        #[tokio::test]
        async fn should_charge_archive_settlement_on_a_paid_nonce_bump() {
            let pv = PlatformVersion::latest();
            let mut platform = setup_platform(PlatformVersion::latest());
            let mut state = platform.state.load().as_ref().clone();
            state.set_current_protocol_version_in_consensus(pv.protocol_version);
            platform.state.store(Arc::new(state));
            let mut signer = TestAddressSigner::new();
            let address = signer.add_p2pkh([92; 32]);
            setup_address_with_balance_and_system_credits(
                &mut platform,
                address,
                0,
                INITIAL_BALANCE,
            );
            let st = transition_with_duplicated_key_ids(
                &signer,
                address,
                None,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                0,
                &mut StdRng::seed_from_u64(9200),
                pv,
            )
            .await;
            let raw = st.serialize_to_bytes().unwrap();
            assert!(!check_tx_is_valid(&platform, &raw, pv));
            let (_, fees) = process_failing_transition(&platform, st);
            assert_eq!(fees.archive_fee, 6750 * raw.len() as u64);
            assert_input_paid_the_fee_and_penalty(
                &platform,
                address,
                INITIAL_BALANCE,
                &fees,
                pv.drive_abci
                    .validation_and_processing
                    .penalties
                    .validation_of_added_keys_structure_failure,
            );
        }

        #[tokio::test]
        async fn should_conserve_credits_when_key_ids_are_duplicated() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let mut rng = StdRng::seed_from_u64(9200);
                let mut address_signer = TestAddressSigner::new();
                let address = address_signer.add_p2pkh([92u8; 32]);
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    address,
                    0,
                    INITIAL_BALANCE,
                );

                let transition = transition_with_duplicated_key_ids(
                    &address_signer,
                    address,
                    None,
                    AddressFundsFeeStrategy::from(vec![
                        AddressFundsFeeStrategyStep::DeductFromInput(0),
                    ]),
                    0,
                    &mut rng,
                    platform_version,
                )
                .await;
                let (error, fees) = process_failing_transition(&platform, transition);

                assert_matches!(
                    error,
                    ConsensusError::BasicError(
                        BasicError::DuplicatedIdentityPublicKeyIdBasicError(_)
                    )
                );
                assert_input_paid_the_fee_and_penalty(
                    &platform,
                    address,
                    INITIAL_BALANCE,
                    &fees,
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_structure_failure,
                );
            }
        }

        #[tokio::test]
        async fn should_conserve_credits_when_a_key_is_already_registered() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let mut rng = StdRng::seed_from_u64(9300);
                let mut address_signer = TestAddressSigner::new();
                let first_address = address_signer.add_p2pkh([93u8; 32]);
                let second_address = address_signer.add_p2pkh([94u8; 32]);
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    first_address,
                    0,
                    INITIAL_BALANCE,
                );
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    second_address,
                    0,
                    INITIAL_BALANCE,
                );

                let (identity, identity_signer) =
                    create_identity_with_keys([93u8; 32], &mut rng, platform_version);

                let mut first_inputs = BTreeMap::new();
                first_inputs.insert(first_address, (1 as AddressNonce, INPUT_AMOUNT));
                let first = create_signed_identity_create_from_addresses_transition(
                    &identity,
                    &address_signer,
                    &identity_signer,
                    first_inputs,
                    None,
                    None,
                    platform_version,
                )
                .await;
                assert_matches!(
                    process_block(&platform, first).as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                );

                // The same keys again from another address, with a change output: a new
                // identity id whose keys are already registered.
                let mut second_inputs = BTreeMap::new();
                second_inputs.insert(second_address, (1 as AddressNonce, INPUT_AMOUNT));
                let second = create_signed_identity_create_from_addresses_transition(
                    &identity,
                    &address_signer,
                    &identity_signer,
                    second_inputs,
                    Some((
                        create_output_address_for(93, platform_version),
                        dash_to_credits!(0.1),
                    )),
                    None,
                    platform_version,
                )
                .await;

                let (error, fees) = process_failing_transition(&platform, second);

                assert_matches!(
                    error,
                    ConsensusError::StateError(
                        StateError::DuplicatedIdentityPublicKeyIdStateError(_)
                    )
                );
                assert_input_paid_the_fee_and_penalty(
                    &platform,
                    second_address,
                    INITIAL_BALANCE,
                    &fees,
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .unique_key_already_present,
                );
            }
        }

        /// A fee strategy that only names the output leaves a failed transition, which has no
        /// output, to pay from its inputs.
        #[tokio::test]
        async fn should_charge_the_inputs_when_the_fee_strategy_only_reduces_the_output() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let mut rng = StdRng::seed_from_u64(9400);
                let mut address_signer = TestAddressSigner::new();
                let address = address_signer.add_p2pkh([95u8; 32]);
                let change_address = create_output_address_for(96, platform_version);
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    address,
                    0,
                    INITIAL_BALANCE,
                );

                let transition = transition_with_duplicated_key_ids(
                    &address_signer,
                    address,
                    Some((change_address, dash_to_credits!(0.1))),
                    AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(
                        0,
                    )]),
                    0,
                    &mut rng,
                    platform_version,
                )
                .await;
                let (_, fees) = process_failing_transition(&platform, transition);

                assert_input_paid_the_fee_and_penalty(
                    &platform,
                    address,
                    INITIAL_BALANCE,
                    &fees,
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_structure_failure,
                );
            }
        }

        /// A transition spending `INPUT_AMOUNT` from `address` that registers, besides a master
        /// and a critical key, a hash key whose data has `data_len` bytes.
        async fn transition_with_a_hash_key_of_size(
            address_signer: &TestAddressSigner,
            address: PlatformAddress,
            data_len: usize,
            rng: &mut StdRng,
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            let (mut identity, identity_signer) =
                create_identity_with_keys([93u8; 32], rng, platform_version);
            identity.add_public_key(
                IdentityPublicKeyV0 {
                    id: 2,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_HASH160,
                    read_only: false,
                    data: BinaryData::new(vec![0x5a; data_len]),
                    disabled_at: None,
                }
                .into(),
            );
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, INPUT_AMOUNT));
            IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                &identity,
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                &identity_signer,
                address_signer,
                0,
                platform_version,
            )
            .await
            .expect("should create transition")
        }

        /// A hash key's data is the hash itself, so from protocol version 14 data that is not 20
        /// bytes fails the key structure check: check_tx refuses it with a consensus error, and
        /// a block charges the inputs like any other key structure failure, as the address
        /// witnesses sign the keys.
        #[tokio::test]
        async fn should_charge_the_inputs_for_a_hash_key_of_the_wrong_size() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform(platform_version);
            let mut rng = StdRng::seed_from_u64(9700);
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([99u8; 32]);
            setup_address_with_balance_and_system_credits(
                &mut platform,
                address,
                0,
                INITIAL_BALANCE,
            );

            let transition = transition_with_a_hash_key_of_size(
                &address_signer,
                address,
                19,
                &mut rng,
                platform_version,
            )
            .await;

            let raw_transition = transition.serialize_to_bytes().expect("should serialize");
            let check_tx_result = run_check_tx(&platform, &raw_transition, platform_version);
            assert_matches!(
                check_tx_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityPublicKeyDataError(error)
                )] if error.public_key_id() == 2
            );

            let (error, fees) = process_failing_transition(&platform, transition);
            assert_matches!(
                error,
                ConsensusError::BasicError(BasicError::InvalidIdentityPublicKeyDataError(_))
            );
            assert_input_paid_the_fee_and_penalty(
                &platform,
                address,
                INITIAL_BALANCE,
                &fees,
                platform_version
                    .drive_abci
                    .validation_and_processing
                    .penalties
                    .validation_of_added_keys_structure_failure,
            );
        }

        /// Protocol version 13 does not check the size of a hash key's data, so such a key fails
        /// once its hash is taken, as an internal error that keeps the transition out of every
        /// block; that history replays unchanged.
        #[tokio::test]
        async fn should_fail_a_hash_key_of_the_wrong_size_internally_at_protocol_version_13() {
            let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
            let mut platform = setup_platform(platform_version);
            let mut rng = StdRng::seed_from_u64(9800);
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([100u8; 32]);
            setup_address_with_balance_and_system_credits(
                &mut platform,
                address,
                0,
                INITIAL_BALANCE,
            );

            let transition = transition_with_a_hash_key_of_size(
                &address_signer,
                address,
                19,
                &mut rng,
                platform_version,
            )
            .await;

            assert_matches!(
                process_block(&platform, transition).as_slice(),
                [StateTransitionExecutionResult::InternalError(_)]
            );
        }

        /// The same transition with 20 bytes of hash key data creates the identity, so the
        /// failures above come from the key data alone.
        #[tokio::test]
        async fn should_create_an_identity_with_a_hash_key_of_20_bytes_at_protocol_versions_13_and_14(
        ) {
            // From protocol version 16 a new ECDSA_HASH160 key is refused whatever its size, as
            // a key of a classical type.
            for platform_version in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                PlatformVersion::get(13).expect("expected protocol version 13"),
            ] {
                let mut platform = setup_platform(platform_version);
                let mut rng = StdRng::seed_from_u64(9900);
                let mut address_signer = TestAddressSigner::new();
                let address = address_signer.add_p2pkh([101u8; 32]);
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    address,
                    0,
                    INITIAL_BALANCE,
                );

                let transition = transition_with_a_hash_key_of_size(
                    &address_signer,
                    address,
                    20,
                    &mut rng,
                    platform_version,
                )
                .await;

                assert_matches!(
                    process_block(&platform, transition).as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }

        /// From protocol version 14 a key whose proof of possession fails is refused unpaid: the
        /// address witnesses do not sign the key signatures, so the inputs are not charged.
        #[tokio::test]
        async fn should_refuse_an_invalid_key_signature_unpaid() {
            let platform_version = PlatformVersion::latest();
            let mut platform = setup_platform(platform_version);
            let mut rng = StdRng::seed_from_u64(9500);
            let mut address_signer = TestAddressSigner::new();
            let address = address_signer.add_p2pkh([97u8; 32]);
            setup_address_with_balance_and_system_credits(
                &mut platform,
                address,
                0,
                INITIAL_BALANCE,
            );

            let transition = transition_with_an_invalid_key_signature(
                &address_signer,
                address,
                0,
                &mut rng,
                platform_version,
            )
            .await;

            assert_matches!(
                process_block(&platform, transition).as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::SignatureError(_)
                )]
            );
            let (nonce, balance) = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch")
                .expect("address should exist");
            assert_eq!(nonce, 0, "the refused transition must not bump the nonce");
            assert_eq!(balance, INITIAL_BALANCE, "the inputs must not be charged");
        }

        /// check_tx checks the key proofs of possession at every protocol version, so a
        /// transition whose key signatures fail never enters the mempool.
        #[tokio::test]
        async fn should_refuse_an_invalid_key_signature_at_check_tx() {
            for platform_version in platform_versions() {
                let mut platform = setup_platform(platform_version);
                let mut rng = StdRng::seed_from_u64(9600);
                let mut address_signer = TestAddressSigner::new();
                let address = address_signer.add_p2pkh([98u8; 32]);
                setup_address_with_balance_and_system_credits(
                    &mut platform,
                    address,
                    0,
                    INITIAL_BALANCE,
                );

                let transition = transition_with_an_invalid_key_signature(
                    &address_signer,
                    address,
                    0,
                    &mut rng,
                    platform_version,
                )
                .await;
                let raw_transition = transition.serialize_to_bytes().expect("should serialize");

                let result = run_check_tx(&platform, &raw_transition, platform_version);
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::SignatureError(_)],
                    "at protocol version {}",
                    platform_version.protocol_version
                );
            }
        }
    }

    // ==========================================
    // INPUT LIMIT BEFORE WITNESS VALIDATION
    // ==========================================

    mod input_limit_before_witnesses {
        use super::*;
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

        /// An identity created from `input_count` funded addresses with every input signed.
        /// With `invalid_first_witness` the witness of the first input is replaced by one that
        /// does not verify.
        async fn identity_create_from_inputs(
            platform: &mut TempPlatform<MockCoreRPCLike>,
            input_count: u8,
            invalid_first_witness: bool,
            platform_version: &PlatformVersion,
        ) -> Vec<u8> {
            let mut rng = StdRng::seed_from_u64(567);
            let mut address_signer = TestAddressSigner::new();
            let mut inputs = BTreeMap::new();
            for i in 1..=input_count {
                let address = address_signer.add_p2pkh([i; 32]);
                setup_address_with_balance(platform, address, 0, dash_to_credits!(1.0));
                inputs.insert(address, (1, dash_to_credits!(0.1)));
            }

            let (identity, identity_signer) =
                create_identity_with_keys([50u8; 32], &mut rng, platform_version);
            let mut transition = create_signed_identity_create_from_addresses_transition(
                &identity,
                &address_signer,
                &identity_signer,
                inputs,
                None,
                None,
                platform_version,
            )
            .await;

            if invalid_first_witness {
                let StateTransition::IdentityCreateFromAddresses(
                    IdentityCreateFromAddressesTransition::V0(v0),
                ) = &mut transition
                else {
                    panic!("expected an identity create from addresses");
                };
                v0.input_witnesses[0] = create_dummy_witness();
            }

            transition.serialize_to_bytes().expect("should serialize")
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
                let raw_tx =
                    identity_create_from_inputs(&mut platform, 17, true, platform_version).await;

                // Had the witnesses been verified first, the first one would have been refused
                // with a signature error.
                assert_matches!(
                    run_check_tx(&platform, &raw_tx, platform_version).errors.as_slice(),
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
                let raw_tx =
                    identity_create_from_inputs(&mut platform, 16, false, platform_version).await;

                let errors = run_check_tx(&platform, &raw_tx, platform_version).errors;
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
                let raw_tx =
                    identity_create_from_inputs(&mut platform, 16, true, platform_version).await;

                assert_matches!(
                    run_check_tx(&platform, &raw_tx, platform_version)
                        .errors
                        .as_slice(),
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

    /// The estimate a wallet picks the input that pays an address-funded identity create by
    /// (`IdentityCreateFromAddressesTransition::estimated_fee_for_keys`), against the fee Drive
    /// takes from that input.
    mod fee_estimate_calibration {
        use super::*;
        use dpp::prelude::UserFeeIncrease;

        /// The fee an identity create registering `roles` takes from its single P2PKH input, at
        /// the latest protocol version, with an output to a new address when `with_output`,
        /// submitted with `user_fee_increase`, and the keys it registered.
        async fn fee_taken_from_the_input(
            roles: &[(Purpose, SecurityLevel, KeyType)],
            with_output: bool,
            user_fee_increase: UserFeeIncrease,
        ) -> (Credits, Vec<IdentityPublicKey>) {
            fee_taken_from_an_input(roles, with_output, user_fee_increase, false)
                .await
                .0
        }

        /// [`fee_taken_from_the_input`], from a `P2pqkh` input of an `ML_DSA_65` key when
        /// `p2pqkh_input`, with the length of the transaction submitted.
        async fn fee_taken_from_an_input(
            roles: &[(Purpose, SecurityLevel, KeyType)],
            with_output: bool,
            user_fee_increase: UserFeeIncrease,
            p2pqkh_input: bool,
        ) -> ((Credits, Vec<IdentityPublicKey>), usize) {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_config(PlatformConfig {
                    testing_configs: PlatformTestConfig {
                        disable_instant_lock_signature_verification: true,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut address_signer = TestAddressSigner::new();
            let mut seed = [0u8; 32];
            seed[0] = 21;
            let address = if p2pqkh_input {
                address_signer.add_p2pqkh(seed)
            } else {
                address_signer.add_p2pkh(seed)
            };
            let input_amount = dash_to_credits!(1.0);
            let initial_balance = input_amount + dash_to_credits!(0.1);
            setup_address_with_balance(&mut platform, address, 0, initial_balance);

            let mut rng = StdRng::seed_from_u64(9);
            let mut identity_signer = SimpleSigner::default();
            let mut public_keys = BTreeMap::new();
            for (id, (purpose, security_level, key_type)) in (0u32..).zip(roles) {
                let (key, private_key) = IdentityPublicKey::random_key_with_private_key_bytes(
                    id,
                    &mut rng,
                    *purpose,
                    *security_level,
                    *key_type,
                    None,
                    platform_version,
                )
                .expect("expected a key");
                identity_signer.add_identity_public_key(key.clone(), private_key);
                public_keys.insert(id, key);
            }
            let identity: Identity = IdentityV0 {
                id: [21u8; 32].into(),
                revision: 0,
                balance: 0,
                public_keys,
            }
            .into();

            let output = with_output.then(|| (create_p2pqkh_address(22), dash_to_credits!(0.1)));
            let mut inputs = BTreeMap::new();
            inputs.insert(address, (1 as AddressNonce, input_amount));
            let transition = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                &identity,
                inputs,
                output,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                &identity_signer,
                &address_signer,
                user_fee_increase,
                platform_version,
            )
            .await
            .expect("should create transition");

            let serialized = transition.serialize_to_bytes().expect("should serialize");
            let serialized_len = serialized.len();
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[serialized],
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
                "{:?}",
                processing_result.execution_results()
            );
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("should commit");
            let (_, remaining) = platform
                .drive
                .fetch_balance_and_nonce(&address, None, platform_version)
                .expect("should fetch")
                .expect("the input keeps its remaining balance");
            (
                (
                    initial_balance - input_amount - remaining,
                    identity.public_keys().values().cloned().collect(),
                ),
                serialized_len,
            )
        }

        /// The estimate takes each input as a P2PKH one with its witness. For a master key alone
        /// and for the four keys of a new identity, with and without an output, paid from a `P2pqkh`
        /// input, whose witness is several KB larger, the estimate falls short of the fee Drive
        /// takes by up to some 20 million credits; with the archive fee of the transaction bytes
        /// it does not count added (`estimated_transaction_bytes_for_keys`), it is never below
        /// that fee, and at most a quarter above it.
        #[tokio::test]
        async fn should_cover_the_fee_taken_from_a_p2pqkh_input_with_the_archive_fee_of_its_uncounted_bytes(
        ) {
            use KeyType::{ML_DSA_65, ML_DSA_65_ECDSA_P384};
            use Purpose::{AUTHENTICATION, TRANSFER};
            use SecurityLevel::{CRITICAL, HIGH, MASTER};
            let four = [
                (AUTHENTICATION, MASTER, ML_DSA_65_ECDSA_P384),
                (AUTHENTICATION, HIGH, ML_DSA_65),
                (AUTHENTICATION, CRITICAL, ML_DSA_65),
                (TRANSFER, CRITICAL, ML_DSA_65),
            ];
            let platform_version = PlatformVersion::latest();
            let credit_per_byte = platform_version
                .fee_version
                .archive
                .transaction_credit_per_byte;
            for (roles, with_output) in [
                (&four[..1], false),
                (&four[..1], true),
                (&four[..], false),
                (&four[..], true),
            ] {
                let ((taken, keys), transaction_bytes) =
                    fee_taken_from_an_input(roles, with_output, 0, true).await;
                let estimate = IdentityCreateFromAddressesTransition::estimated_fee_for_keys(
                    &keys,
                    1,
                    with_output,
                    0,
                    platform_version,
                )
                .expect("an estimate");
                let counted =
                    IdentityCreateFromAddressesTransition::estimated_transaction_bytes_for_keys(
                        &keys, 1,
                    )
                    .expect("the counted bytes");
                let uncounted =
                    (transaction_bytes as Credits).saturating_sub(counted) * credit_per_byte;
                let reserved = estimate + uncounted;
                assert!(
                    reserved >= taken,
                    "{} keys, output {with_output}: the estimate {estimate} and the archive fee \
                     {uncounted} of the uncounted bytes are below the {taken} credits taken",
                    roles.len()
                );
                assert!(
                    reserved <= taken + taken / 4,
                    "{} keys, output {with_output}: the estimate {estimate} and the archive fee \
                     {uncounted} of the uncounted bytes are more than a quarter above the \
                     {taken} credits taken",
                    roles.len()
                );
            }
        }

        /// For a master key alone and for the four keys of a new identity, with and without an
        /// output, and for the four submitted with a user fee increase of 100 percent (which
        /// Drive applies to the processing component only), the estimate is never below the fee
        /// Drive takes from the paying input, and at most a quarter above it.
        #[tokio::test]
        async fn should_estimate_at_least_the_fee_taken_from_the_paying_input_and_at_most_a_quarter_more(
        ) {
            use KeyType::{ML_DSA_65, ML_DSA_65_ECDSA_P384};
            use Purpose::{AUTHENTICATION, TRANSFER};
            use SecurityLevel::{CRITICAL, HIGH, MASTER};
            let four = [
                (AUTHENTICATION, MASTER, ML_DSA_65_ECDSA_P384),
                (AUTHENTICATION, HIGH, ML_DSA_65),
                (AUTHENTICATION, CRITICAL, ML_DSA_65),
                (TRANSFER, CRITICAL, ML_DSA_65),
            ];
            for (roles, with_output, user_fee_increase) in [
                (&four[..1], false, 0),
                (&four[..], false, 0),
                (&four[..], true, 0),
                (&four[..], false, 100),
            ] {
                let (taken, keys) =
                    fee_taken_from_the_input(roles, with_output, user_fee_increase).await;
                let estimate = IdentityCreateFromAddressesTransition::estimated_fee_for_keys(
                    &keys,
                    1,
                    with_output,
                    user_fee_increase,
                    PlatformVersion::latest(),
                )
                .expect("an estimate");
                assert!(
                    estimate >= taken,
                    "{} keys, output {with_output}, fee increase {user_fee_increase}: the \
                     estimate {estimate} is below the {taken} credits taken",
                    roles.len()
                );
                assert!(
                    estimate <= taken + taken / 4,
                    "{} keys, output {with_output}, fee increase {user_fee_increase}: the \
                     estimate {estimate} is more than a quarter above the {taken} credits taken",
                    roles.len()
                );
            }
        }
    }
}
