use super::*;

mod new_token_rules;
mod readonly_contract;
mod stored_with_schemas;

mod token_config_update_tests {
    use super::*;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::associated_token::token_configuration_convention::TokenConfigurationConvention;
    use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;

    mod non_group {
        use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
        use dpp::block::epoch::Epoch;
        use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
        use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
        use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
        use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
        use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
        use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
        use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
        use dpp::state_transition::proof_result::StateTransitionProofResult;
        use drive::drive::Drive;

        use super::*;
        #[tokio::test]
        async fn test_token_config_update_by_owner_changing_total_max_supply() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), Some(1000000));
        }

        /// Added this test to verify that adding "note" property to token history contract document types
        /// Makes the proof verification work
        #[tokio::test]
        async fn test_token_config_update_by_owner_changing_total_max_supply_with_public_note() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                Some("this is a public note".to_string()),
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            if processing_result.valid_count() == 1 {
                let proof_result = platform
                    .platform
                    .drive
                    .prove_state_transition(&config_update_transition, None, platform_version)
                    .map_err(|e| e.to_string())
                    .expect("expected to create proof");

                if let Some(proof_error) = proof_result.first_error() {
                    panic!("proof_result is not valid with error {}", proof_error);
                }

                let proof_data = proof_result
                    .into_data()
                    .map_err(|e| e.to_string())
                    .expect("expected to get proof data");

                let (_, verification_result) =
                    Drive::verify_state_transition_was_executed_with_proof(
                        &config_update_transition,
                        &BlockInfo::default(),
                        &proof_data,
                        &|id: &Identifier| {
                            if *id == contract.id() {
                                Ok(Some(contract.clone().into()))
                            } else {
                                Ok(None)
                            }
                        },
                        platform_version,
                    )
                    .map(|(root_hash, outcome)| (root_hash, outcome.into_result()))
                    .map_err(|e| e.to_string())
                    .expect("expected to verify state transition");

                let StateTransitionProofResult::VerifiedTokenActionWithDocument(_document) =
                    verification_result
                else {
                    panic!(
                        "verification_result expected config update document, but got: {:?}",
                        verification_result
                    );
                };
            }

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), Some(1000000));
        }

        #[tokio::test]
        async fn test_token_config_update_by_owner_changing_total_max_supply_to_less_than_current_supply(
        ) {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000)),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::TokenSettingMaxSupplyToLessThanCurrentSupplyError(_)
                    ),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), None);
        }

        #[tokio::test]
        async fn test_token_config_update_set_max_supply_equal_to_current_supply_succeeds() {
            // The max-supply check rejects only max_supply < current_supply (a strict `>`
            // comparison in the token config-update state validation). Setting max_supply
            // to EXACTLY the current supply must therefore be allowed. The existing
            // coverage only checks the rejected (max < current) side.
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            // base_supply 100_000 (so current supply is 100_000), owner may change max.
            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            // Prove the precondition rather than relying on the fixture default: the
            // current supply must be exactly 100_000 before we set max_supply to it.
            let current_supply = platform
                .drive
                .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
                .expect("expected to fetch total supply");
            assert_eq!(current_supply, Some(100000));

            // Set max_supply to exactly the current supply (100_000).
            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(100000)),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create config update transition");

            let serialized = config_update_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), Some(100000));
        }

        #[tokio::test]
        async fn test_token_config_update_raise_max_supply_then_mint_into_headroom() {
            // A valid token sitting at its cap (base_supply == max_supply == 100_000)
            // cannot mint until max_supply is raised. This pins the intended expansion
            // path: a mint at the cap is rejected, the owner raises max_supply, and a
            // subsequent mint into the new headroom succeeds.
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            // Valid token: base_supply == max_supply, so it starts exactly at the cap.
            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply(Some(100000));
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            // Prove the precondition: the token starts exactly at its cap (100_000).
            let current_supply = platform
                .drive
                .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
                .expect("expected to fetch total supply");
            assert_eq!(current_supply, Some(100000));

            // A mint of 1 at the cap is rejected.
            let mint_blocked = BatchTransition::new_token_mint_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                1,
                Some(identity.id()),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create mint transition");

            let serialized = mint_blocked
                .serialize_to_bytes()
                .expect("expected to serialize");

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

            // Assert the full payload: minting 1 when current_supply == max_supply == 100_000.
            let results = processing_result.execution_results();
            assert_matches!(
                results.as_slice(),
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::TokenMintPastMaxSupplyError(_)),
                    ..
                }]
            );
            let PaidConsensusError {
                error: ConsensusError::StateError(StateError::TokenMintPastMaxSupplyError(err)),
                ..
            } = &results[0]
            else {
                unreachable!("asserted TokenMintPastMaxSupplyError above");
            };
            assert_eq!(err.amount(), 1);
            assert_eq!(err.current_supply(), 100000);
            assert_eq!(err.max_supply(), 100000);

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Raise max_supply to 200_000.
            let raise_max = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(200000)),
                None,
                None,
                &key,
                3,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create config update transition");

            let serialized = raise_max
                .serialize_to_bytes()
                .expect("expected to serialize");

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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Directly confirm the config was raised (the mint below also proves it, but
            // this test advertises the raise, so assert it explicitly).
            let updated_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            let updated_token_config = updated_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), Some(200000));

            // A mint into the new headroom now succeeds.
            let mint_ok = BatchTransition::new_token_mint_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                10000,
                Some(identity.id()),
                None,
                None,
                &key,
                4,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create mint transition");

            let serialized = mint_ok.serialize_to_bytes().expect("expected to serialize");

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
                [StateTransitionExecutionResult::SuccessfulExecution { .. }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let total_supply = platform
                .drive
                .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
                .expect("expected to fetch total supply");
            assert_eq!(total_supply, Some(110000));
        }

        #[tokio::test]
        async fn test_token_config_update_by_owner_change_admin_to_another_identity() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupplyControlGroup(
                    AuthorizedActionTakers::Identity(identity_2.id()),
                ),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                None,
                None,
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), Some(1000000));
        }

        #[tokio::test]
        async fn test_token_config_update_by_owner_change_admin_to_a_non_existent_identity_error() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let identity_2_id = Identifier::random_with_rng(&mut rng);

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupplyControlGroup(
                    AuthorizedActionTakers::Identity(identity_2_id),
                ),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::NewAuthorizedActionTakerIdentityDoesNotExistError(_)
                    ),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_token_config_update_by_owner_change_admin_to_a_non_existent_group_error() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupplyControlGroup(AuthorizedActionTakers::Group(
                    0,
                )),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::NewAuthorizedActionTakerGroupDoesNotExistError(_)
                    ),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_token_config_update_by_owner_change_admin_to_main_group_not_set_error() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupplyControlGroup(
                    AuthorizedActionTakers::MainGroup,
                ),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::NewAuthorizedActionTakerMainGroupNotSetError(_)
                    ),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
        }

        #[tokio::test]
        async fn test_token_config_update_by_owner_changing_main_control_group() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_main_control_group_can_be_modified(
                        AuthorizedActionTakers::ContractOwner,
                    );
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MainControlGroup(Some(0)),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.main_control_group(), Some(0));
        }

        #[tokio::test]
        async fn test_token_config_update_preserves_required_main_group() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(91827);
            let platform_state = platform.state.load();
            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_main_control_group(Some(0));
                    token_configuration.set_main_control_group_can_be_modified(
                        AuthorizedActionTakers::ContractOwner,
                    );
                    token_configuration.set_freeze_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::MainGroup,
                            admin_action_takers: AuthorizedActionTakers::ContractOwner,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1)].into(),
                            required_power: 1,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MainControlGroup(None),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create token config update transition");

            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected serialized state transition")],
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
                [PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::MainGroupIsNotDefinedError(_)),
                    ..
                }]
            );

            let stored_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    Some(&transaction),
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            assert_eq!(
                stored_contract
                    .contract
                    .expected_token_configuration(0)
                    .expect("expected token configuration")
                    .main_control_group(),
                Some(0)
            );
        }

        /// Drive only writes a token's perpetual distribution storage when the token is
        /// created, so a config update must never be able to introduce or change one: the
        /// change item is refused at structure validation even when the token's
        /// `perpetual_distribution_rules` authorize the sender. If this gate is ever lifted,
        /// the config update has to start maintaining that storage, otherwise the claim
        /// below fails inside the grove batch instead of with a consensus error.
        #[tokio::test]
        async fn test_token_config_update_by_owner_setting_perpetual_distribution_is_unsupported() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration
                        .distribution_rules_mut()
                        .set_perpetual_distribution_rules(ChangeControlRules::V0(
                            ChangeControlRulesV0 {
                                authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                                admin_action_takers: AuthorizedActionTakers::NoOne,
                                changing_authorized_action_takers_to_no_one_allowed: false,
                                changing_admin_action_takers_to_no_one_allowed: false,
                                self_changing_admin_action_takers_allowed: false,
                            },
                        ));
                }),
                None,
                None,
                None,
                platform_version,
            );

            assert!(contract
                .expected_token_configuration(0)
                .expect("expected token configuration")
                .distribution_rules()
                .perpetual_distribution()
                .is_none());

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::PerpetualDistribution(Some(
                    TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                        distribution_type: RewardDistributionType::BlockBasedDistribution {
                            interval: 10,
                            function: DistributionFunction::FixedAmount { amount: 50 },
                        },
                        distribution_recipient: TokenDistributionRecipient::ContractOwner,
                    }),
                )),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Refused at basic structure, before the identity contract nonce is bumped.
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(BasicError::UnsupportedFeatureError(_))
                )]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let stored_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            assert_eq!(stored_contract.contract.version(), contract.version());
            assert!(stored_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration")
                .distribution_rules()
                .perpetual_distribution()
                .is_none());

            fast_forward_to_block(&platform, 10_200_000_000, 40, 42, 1, false);

            let claim_transition = BatchTransition::new_token_claim_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenDistributionType::Perpetual,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let claim_serialized_transition = claim_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[claim_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo {
                        time_ms: 10_200_100_000,
                        height: 41,
                        core_height: 42,
                        epoch: Epoch::new(1).unwrap(),
                    },
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // Nothing was configured, so the claim is an ordinary consensus rejection and
            // not the internal error a half-applied distribution would produce.
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::InvalidTokenClaimPropertyMismatch(_)
                    ),
                    ..
                }]
            );
        }
    }

    mod with_group {
        use super::*;
        use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
        use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
        use dpp::group::action_event::GroupActionEvent;
        use dpp::group::group_action::v0::GroupActionV0;
        use dpp::group::group_action::GroupAction;
        use dpp::tests::fixtures::get_token_conventions_with_localizations_fixture;
        use dpp::tokens::token_event::TokenEvent;

        #[tokio::test]
        async fn test_token_config_update_by_group_member_changing_total_max_supply_not_using_group_gives_error(
        ) {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                None,
                None,
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(_)),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), None);
        }

        #[tokio::test]
        async fn test_token_config_update_by_group_member_changing_total_max_supply() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                2,
                &TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), None);

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), Some(1000000));
        }

        #[tokio::test]
        async fn test_token_config_update_by_group_member_changing_main_control_group() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration
                        .set_main_control_group_can_be_modified(AuthorizedActionTakers::Group(0));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                2,
                &TokenConfigurationChangeItem::MainControlGroup(Some(0)),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MainControlGroup(Some(0)),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            // only proposed so far, group power 1 of required 2
            assert_eq!(updated_token_config.main_control_group(), None);

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MainControlGroup(Some(0)),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.main_control_group(), Some(0));
        }

        #[tokio::test]
        async fn test_token_config_update_main_control_group_unauthorized_reports_configured_rule()
        {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, _, _) = setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_3, signer_3, key_3) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration
                        .set_main_control_group_can_be_modified(AuthorizedActionTakers::Group(0));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            // identity_3 is neither the owner nor a member of group 0
            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_3.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MainControlGroup(Some(0)),
                None,
                None,
                &key_3,
                2,
                0,
                &signer_3,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // The error must report the configured rule (Group(0)), not NoOne
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(
                        error
                    )),
                    ..
                }] if *error.authorized_action_takers() == AuthorizedActionTakers::Group(0)
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.main_control_group(), None);
        }

        #[tokio::test]
        async fn test_token_config_update_by_group_member_changing_minting_destination_group() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_3, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_4, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration
                        .distribution_rules_mut()
                        .set_minting_allow_choosing_destination(false);
                    token_configuration
                        .distribution_rules_mut()
                        .set_minting_allow_choosing_destination_rules(ChangeControlRules::V0(
                            ChangeControlRulesV0 {
                                authorized_to_make_change: AuthorizedActionTakers::Group(1),
                                admin_action_takers: AuthorizedActionTakers::Group(0),
                                changing_authorized_action_takers_to_no_one_allowed: false,
                                changing_admin_action_takers_to_no_one_allowed: false,
                                self_changing_admin_action_takers_allowed: false,
                            },
                        ));
                }),
                None,
                Some(
                    [
                        (
                            0,
                            Group::V0(GroupV0 {
                                members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                        (
                            1,
                            Group::V0(GroupV0 {
                                members: [(identity_3.id(), 1), (identity_4.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                    ]
                    .into(),
                ),
                None,
                platform_version,
            );

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                2,
                &TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(0),
                ),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(0),
                ),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .authorized_to_make_change_action_takers(),
                &AuthorizedActionTakers::Group(1)
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(0),
                ),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .authorized_to_make_change_action_takers(),
                &AuthorizedActionTakers::Group(0)
            );

            // now that we are group 0 as the group that can make the change, let's make the change to allow minting to choose the destination

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                3,
                &TokenConfigurationChangeItem::MintingAllowChoosingDestination(true),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestination(true),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                3,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert!(!updated_token_config
                .distribution_rules()
                .minting_allow_choosing_destination());

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestination(true),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                3,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert!(updated_token_config
                .distribution_rules()
                .minting_allow_choosing_destination());
        }

        #[tokio::test]
        async fn test_token_config_update_by_group_member_changing_minting_admin_group() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_3, signer_3, key_3) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_4, signer_4, key_4) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration
                        .distribution_rules_mut()
                        .set_minting_allow_choosing_destination_rules(ChangeControlRules::V0(
                            ChangeControlRulesV0 {
                                authorized_to_make_change: AuthorizedActionTakers::Group(1),
                                admin_action_takers: AuthorizedActionTakers::Group(0),
                                changing_authorized_action_takers_to_no_one_allowed: false,
                                changing_admin_action_takers_to_no_one_allowed: false,
                                self_changing_admin_action_takers_allowed: true,
                            },
                        ));
                }),
                None,
                Some(
                    [
                        (
                            0,
                            Group::V0(GroupV0 {
                                members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                        (
                            1,
                            Group::V0(GroupV0 {
                                members: [(identity_3.id(), 1), (identity_4.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                        (
                            2,
                            Group::V0(GroupV0 {
                                members: [(identity.id(), 1), (identity_4.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                    ]
                    .into(),
                ),
                None,
                platform_version,
            );

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                2,
                &TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup(
                    AuthorizedActionTakers::Group(1),
                ),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup(
                    AuthorizedActionTakers::Group(1),
                ),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .admin_action_takers(),
                &AuthorizedActionTakers::Group(0)
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationAdminGroup(
                    AuthorizedActionTakers::Group(1),
                ),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .admin_action_takers(),
                &AuthorizedActionTakers::Group(1)
            );

            // The admin group has changed to 1, let's try to do an action with admin group as 0.

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(2),
                ),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                3,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            // It should fail because the authorized group to do this action is now 1

            assert_matches!(
                processing_result.execution_results().as_slice(),
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(_)),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Let's try doing this action with group 1

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity_3.id().as_bytes(),
                2,
                &TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(2),
                ),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_3.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(2),
                ),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
                &key_3,
                2,
                0,
                &signer_3,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .authorized_to_make_change_action_takers(),
                &AuthorizedActionTakers::Group(1)
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_4.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MintingAllowChoosingDestinationControlGroup(
                    AuthorizedActionTakers::Group(2),
                ),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 1,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_4,
                2,
                0,
                &signer_4,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .distribution_rules()
                    .minting_allow_choosing_destination_rules()
                    .authorized_to_make_change_action_takers(),
                &AuthorizedActionTakers::Group(2)
            );
        }

        #[tokio::test]
        async fn test_token_config_change_own_admin_group_give_control_power_and_change_admin_back()
        {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_3, signer_3, key_3) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_4, signer_4, key_4) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_5, signer_5, key_5) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_conventions_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            admin_action_takers: AuthorizedActionTakers::Group(1),
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: true,
                        },
                    ));
                }),
                None,
                Some(
                    [
                        (
                            0,
                            Group::V0(GroupV0 {
                                members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                        (
                            1,
                            Group::V0(GroupV0 {
                                members: [
                                    (identity_3.id(), 1),
                                    (identity_4.id(), 1),
                                    (identity_5.id(), 1),
                                ]
                                .into(),
                                required_power: 2,
                            }),
                        ),
                    ]
                    .into(),
                ),
                None,
                platform_version,
            );

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity_3.id().as_bytes(),
                2,
                &TokenConfigurationChangeItem::ConventionsAdminGroup(
                    AuthorizedActionTakers::Group(0),
                ),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_3.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::Group(
                    0,
                )),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
                &key_3,
                2,
                0,
                &signer_3,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .conventions_change_rules()
                    .admin_action_takers(),
                &AuthorizedActionTakers::Group(1)
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_4.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::Group(
                    0,
                )),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 1,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_4,
                2,
                0,
                &signer_4,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .conventions_change_rules()
                    .admin_action_takers(),
                &AuthorizedActionTakers::Group(0)
            );
            assert_eq!(new_contract.contract.version(), 2);

            // 5 is late to the game, admin control has already been transferred, he should get an error
            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_5.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::Group(
                    0,
                )),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 1,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_5,
                2,
                0,
                &signer_5,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::GroupActionAlreadyCompletedError(_)
                    ),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Let's try if he proposes it now

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_5.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::Group(
                    0,
                )),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
                &key_5,
                3,
                0,
                &signer_5,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(_)),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Now let's have Group 0 change the control of the conventions to identity 2 only

            let action_id_change_control =
                TokenConfigUpdateTransition::calculate_action_id_with_fields(
                    token_id.as_bytes(),
                    identity.id().as_bytes(),
                    2,
                    &TokenConfigurationChangeItem::ConventionsControlGroup(
                        AuthorizedActionTakers::Identity(identity_2.id()),
                    ),
                    platform_version,
                )
                .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsControlGroup(
                    AuthorizedActionTakers::Identity(identity_2.id()),
                ),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsControlGroup(
                    AuthorizedActionTakers::Identity(identity_2.id()),
                ),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id: action_id_change_control,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .conventions_change_rules()
                    .authorized_to_make_change_action_takers(),
                &AuthorizedActionTakers::Identity(identity_2.id())
            );
            assert_eq!(new_contract.contract.version(), 3);

            // Now let's have Group 0 hand it back to Group 1

            let action_id_return = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                3,
                &TokenConfigurationChangeItem::ConventionsAdminGroup(
                    AuthorizedActionTakers::Group(1),
                ),
                platform_version,
            )
            .expect("expected to calculate action id");

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::Group(
                    1,
                )),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                3,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::ConventionsAdminGroup(AuthorizedActionTakers::Group(
                    1,
                )),
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id: action_id_return,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                3,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(
                updated_token_config
                    .conventions_change_rules()
                    .admin_action_takers(),
                &AuthorizedActionTakers::Group(1)
            );
            assert_eq!(new_contract.contract.version(), 4);

            // Not let's try identity 3 to change the conventions (should fail)

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_3.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::Conventions(TokenConfigurationConvention::V0(
                    TokenConfigurationConventionV0 {
                        localizations: [(
                            "en".to_string(),
                            TokenConfigurationLocalizationV0 {
                                should_capitalize: true,
                                singular_form: "garzon".to_string(),
                                plural_form: "garzons".to_string(),
                            }
                            .into(),
                        )]
                        .into(),
                        decimals: 8,
                    },
                )),
                None,
                None,
                &key_3,
                3,
                0,
                &signer_3,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(_)),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Not let's try identity 2 to change the conventions (should succeed)

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::Conventions(TokenConfigurationConvention::V0(
                    TokenConfigurationConventionV0 {
                        localizations: [(
                            "en".to_string(),
                            TokenConfigurationLocalizationV0 {
                                should_capitalize: true,
                                singular_form: "garzon".to_string(),
                                plural_form: "garzons".to_string(),
                            }
                            .into(),
                        )]
                        .into(),
                        decimals: 8,
                    },
                )),
                None,
                None,
                &key_2,
                4,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
        }

        /// A conventions change with 1,250 valid localizations encodes in
        /// about 16 KB, but its localizations map claims 100,000 bytes at its
        /// length prefix. Drive used to read the stored action under the
        /// budget proofs decode under, so the second member's signature ended
        /// in an internal error and the change could never be applied.
        #[tokio::test]
        async fn should_let_a_group_co_sign_a_conventions_change_with_1250_localizations() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, signer_2, key_2) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_conventions_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let conventions = get_token_conventions_with_localizations_fixture(1_250);
            let change = TokenConfigurationChangeItem::Conventions(conventions.clone());

            let action_id = TokenConfigUpdateTransition::calculate_action_id_with_fields(
                token_id.as_bytes(),
                identity.id().as_bytes(),
                2,
                &change,
                platform_version,
            )
            .expect("expected to calculate action id");

            let proposal = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                change.clone(),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition")
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[proposal],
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

            // The proposal stored the action as it was proposed.
            let stored = platform
                .drive
                .fetch_action_id_info_keep_serialized(
                    contract.id(),
                    0,
                    action_id,
                    None,
                    platform_version,
                )
                .expect("expected the proposed action to be stored");
            let proposed = GroupAction::V0(GroupActionV0 {
                contract_id: contract.id(),
                proposer_id: identity.id(),
                token_contract_position: 0,
                event: GroupActionEvent::TokenEvent(TokenEvent::ConfigUpdate(change.clone(), None)),
            });
            assert_eq!(
                stored,
                proposed
                    .serialize_to_bytes()
                    .expect("expected to encode the action")
            );

            let co_signature = BatchTransition::new_token_config_update_transition(
                token_id,
                identity_2.id(),
                contract.id(),
                0,
                change,
                None,
                Some(
                    GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                        GroupStateTransitionInfo {
                            group_contract_position: 0,
                            action_id,
                            action_is_proposer: false,
                        },
                    ),
                ),
                &key_2,
                2,
                0,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition")
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[co_signature],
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

            let new_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            let updated_token_config = new_contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.conventions(), &conventions);
        }

        #[tokio::test]
        async fn test_token_config_update_as_group_member_but_group_not_needed() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(49853);

            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (identity_2, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                Some(
                    [(
                        0,
                        Group::V0(GroupV0 {
                            members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                            required_power: 2,
                        }),
                    )]
                    .into(),
                ),
                None,
                platform_version,
            );

            let config_update_transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1000000)),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

            let config_update_transition_serialized_transition = config_update_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[config_update_transition_serialized_transition.clone()],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(_)),
                    ..
                }]
            );

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            let contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch token balance")
                .expect("expected contract");
            let updated_token_config = contract
                .contract
                .expected_token_configuration(0)
                .expect("expected token configuration");
            assert_eq!(updated_token_config.max_supply(), None);
        }

        #[tokio::test]
        async fn test_token_config_update_rejects_substitute_group_quorum() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .with_latest_protocol_version()
                .build_with_mock_rpc()
                .set_genesis_state();

            let mut rng = StdRng::seed_from_u64(73119);
            let platform_state = platform.state.load();

            let (identity, signer, key) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));
            let (identity_2, _, _) =
                setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

            let (contract, token_id) = create_token_contract_with_owner_identity(
                &mut platform,
                identity.id(),
                Some(|token_configuration: &mut TokenConfiguration| {
                    token_configuration.set_max_supply_change_rules(ChangeControlRules::V0(
                        ChangeControlRulesV0 {
                            authorized_to_make_change: AuthorizedActionTakers::Group(0),
                            admin_action_takers: AuthorizedActionTakers::NoOne,
                            changing_authorized_action_takers_to_no_one_allowed: false,
                            changing_admin_action_takers_to_no_one_allowed: false,
                            self_changing_admin_action_takers_allowed: false,
                        },
                    ));
                }),
                None,
                Some(
                    [
                        (
                            0,
                            Group::V0(GroupV0 {
                                members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                                required_power: 2,
                            }),
                        ),
                        (
                            1,
                            Group::V0(GroupV0 {
                                members: [(identity.id(), 1)].into(),
                                required_power: 1,
                            }),
                        ),
                    ]
                    .into(),
                ),
                None,
                platform_version,
            );

            let transition = BatchTransition::new_token_config_update_transition(
                token_id,
                identity.id(),
                contract.id(),
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1_000_000)),
                None,
                Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(1)),
                &key,
                2,
                0,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create token config update transition");

            let serialized_transition = transition
                .serialize_to_bytes()
                .expect("expected serialized state transition");
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[serialized_transition],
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
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::UnauthorizedTokenActionError(_)),
                    ..
                }]
            );

            let stored_contract = platform
                .drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    Some(&transaction),
                    platform_version,
                )
                .unwrap()
                .expect("expected to fetch contract")
                .expect("expected contract");
            assert_eq!(
                stored_contract
                    .contract
                    .expected_token_configuration(0)
                    .expect("expected token configuration")
                    .max_supply(),
                None
            );
        }
    }
}
