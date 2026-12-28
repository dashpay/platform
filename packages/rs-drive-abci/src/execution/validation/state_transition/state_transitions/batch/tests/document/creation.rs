use super::*;

mod creation_tests {
    use crate::platform_types::platform_state::PlatformState;
    use super::*;
    use dapi_grpc::platform::v0::{get_contested_resource_vote_state_request, get_contested_resource_vote_state_response, GetContestedResourceVoteStateRequest, GetContestedResourceVoteStateResponse};
    use dapi_grpc::platform::v0::get_contested_resource_vote_state_request::get_contested_resource_vote_state_request_v0::ResultType;
    use dapi_grpc::platform::v0::get_contested_resource_vote_state_request::GetContestedResourceVoteStateRequestV0;
    use dapi_grpc::platform::v0::get_contested_resource_vote_state_response::{get_contested_resource_vote_state_response_v0, GetContestedResourceVoteStateResponseV0};
    use assert_matches::assert_matches;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::prelude::Identifier;
    use rand::distributions::Standard;
    use dpp::consensus::basic::document::DocumentFieldMaxSizeExceededError;
    use dpp::consensus::ConsensusError;
    use dpp::consensus::basic::BasicError;
    use dpp::fee::fee_result::refunds::FeeRefunds;
    use dpp::fee::fee_result::FeeResult;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::v0::DataContractConfigSettersV0;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
    use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
    use dpp::document::Document;
    use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
    use crate::test::helpers::dpns::set_dpns_preorder_hashes;
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice::TowardsIdentity;
    use dpp::voting::vote_polls::contested_document_resource_vote_poll::required_vote_resolution_fund;
    use drive::util::object_size_info::DataContractResolvedInfo;
    use drive::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePollWithContractInfoAllowBorrowed;
    use drive::query::vote_poll_vote_state_query::ContestedDocumentVotePollDriveQueryResultType::DocumentsAndVoteTally;
    use drive::query::vote_poll_vote_state_query::ResolvedContestedDocumentVotePollDriveQuery;
    use drive::util::test_helpers::setup_contract;
    use crate::test::helpers::masternode_history::{masternode, operator_key_changes, replay_masternode_history};
    use crate::test::helpers::setup::TempPlatform;
    use dpp::identifier::MasternodeIdentifiers;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::execution::validation::state_transition::state_transitions::tests::{add_contender_to_dpns_name_contest, add_contender_to_dpns_name_contest_paying, create_dpns_identity_name_contest, create_dpns_name_contest_give_key_info, dpns_name_vote_poll, fill_contest_with_bare_contenders, perform_votes_multi, DpnsContenderJoin};
    use drive::drive::votes::paths::VotePollPaths;
    use drive::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::resolve::ContestedDocumentResourceVotePollResolver;
    use drive::fees::op::LowLevelDriveOperation;
    use drive::grovedb::Element;
    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use std::sync::Arc;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::PaidConsensusError;
    use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
    use dpp::consensus::state::state_error::StateError;
    use dpp::dashcore::Network;
    use dpp::dashcore::Network::Testnet;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::document::transfer::Transferable;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyID;
    use dpp::identity::SecurityLevel;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::{DocumentCreateTransition, BatchTransitionV0};
    use dpp::state_transition::StateTransition;
    use dpp::data_contract::accessors::v1::DataContractV1Getters;
    use dpp::data_contract::document_type::accessors::DocumentTypeV1Getters;
    use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
    use dpp::tokens::token_amount_on_contract_token::DocumentActionTokenCost;
    use dpp::tokens::token_payment_info::TokenPaymentInfo;
    use dpp::tokens::token_payment_info::v0::TokenPaymentInfoV0;
    use crate::config::PlatformConfig;
    use crate::execution::validation::state_transition::batch::state::v0::fetch_documents::has_contested_document_with_document_id;
    use crate::execution::validation::state_transition::tests::{create_card_game_external_token_contract_with_owner_identity, create_card_game_internal_token_contract_with_owner_identity_transfer_tokens, create_token_contract_with_owner_identity};
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::SuccessfulExecution;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;

    /// The block after the one holding the preorders: from protocol version 15 a domain
    /// reveals a preorder made in an earlier block.
    fn block_after_the_preorders() -> BlockInfo {
        BlockInfo::default_with_height(1)
    }

    #[tokio::test]
    async fn test_document_creation() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");
        let dashpay_contract = dashpay.clone();

        let profile = dashpay_contract
            .document_type_for_name("profile")
            .expect("expected a profile document type");

        assert!(profile.documents_mutable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = profile
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(profile, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        set_valid_profile_payment_addresses(&mut document, profile);

        document.set("avatarUrl", "http://test.com/bob.jpg".into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                profile,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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

    /// Up to protocol version 14 the profile data trigger checks the type byte of
    /// both DIP-33 payment addresses; at 15 the DashPay v3 rules
    /// `corePaymentAddressType` and `platformPaymentAddressType` do. From 16 DashPay
    /// v4 takes a post-quantum Platform address and no new one of these two types
    /// (`dashpay_v4`).
    #[tokio::test]
    async fn should_enforce_profile_payment_address_type_bytes() {
        for protocol_version in [14, 15] {
            enforce_profile_payment_address_type_bytes_at(protocol_version).await;
        }
    }

    async fn enforce_profile_payment_address_type_bytes_at(protocol_version: u32) {
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::state::data_trigger::DataTriggerError;
        use dpp::consensus::state::state_error::StateError;

        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a known protocol version");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(437);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");
        let dashpay_contract = dashpay.clone();

        let profile = dashpay_contract
            .document_type_for_name("profile")
            .expect("expected a profile document type");

        // (field under test, leading type byte, accepted)
        let cases = [
            ("corePaymentAddress", 0x00u8, true),
            ("corePaymentAddress", 0x01, true),
            ("corePaymentAddress", 0x02, false),
            ("corePaymentAddress", 0x3a, false),
            ("platformPaymentAddress", 0x00, true),
            ("platformPaymentAddress", 0x01, true),
            ("platformPaymentAddress", 0x14, false),
            ("platformPaymentAddress", 0xff, false),
        ];

        for (field, leading_byte, expect_valid) in cases {
            let entropy = Bytes32::random_with_rng(&mut rng);

            let mut document = profile
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    identity.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random document");
            document
                .set_id_for_creation(profile, &entropy.0, 2, platform_version)
                .expect("expected to set the document id");

            // start from valid values for both fields, then set the case under test
            set_valid_profile_payment_addresses(&mut document, profile);

            let mut address = vec![leading_byte];
            address.extend([0u8; 20]);
            document.set(field, address.into());
            document.set("avatarUrl", "http://test.com/bob.jpg".into());

            let documents_batch_create_transition =
                BatchTransition::new_document_creation_transition_from_document(
                    document,
                    profile,
                    entropy.0,
                    &key,
                    2,
                    0,
                    None,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create documents batch transition");

            let documents_batch_create_serialized_transition = documents_batch_create_transition
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

            // each case runs in its own discarded transaction, so state and
            // identity nonces are untouched between cases
            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &vec![documents_batch_create_serialized_transition.clone()],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            if expect_valid {
                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }],
                    "{field} with type byte 0x{leading_byte:02x} must be accepted at protocol \
                     version {protocol_version}"
                );
            } else if protocol_version <= 14 {
                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(StateError::DataTriggerError(
                            DataTriggerError::DataTriggerConditionError(_)
                        )),
                        ..
                    }],
                    "{field} with type byte 0x{leading_byte:02x} must be rejected by the data \
                     trigger at protocol version {protocol_version}"
                );
            } else {
                let rule = format!("{field}Type");
                assert_matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::BasicError(
                            BasicError::DocumentPropertyConstraintViolatedError(e)
                        ),
                        ..
                    }] if e.constraint() == rule,
                    "{field} with type byte 0x{leading_byte:02x} must be rejected by the \
                     {rule} rule at protocol version {protocol_version}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_document_creation_should_fail_when_creator_id_is_provided() {
        let platform_version = PlatformVersion::latest();
        let (mut platform, contract) = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_initial_state_structure()
            .with_crypto_card_game_transfer_only(Transferable::Always);

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a card document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());
        document.set("imageUrl", "https://example.com/card.png".into());

        let forged_creator_bytes = Bytes32::random_with_rng(&mut rng);
        let forged_creator = Identifier::from(forged_creator_bytes.0);
        document.set("$creatorId", forged_creator.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.invalid_paid_count(), 1);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let result = processing_result.into_execution_results().remove(0);
        let PaidConsensusError {
            error: consensus_error,
            ..
        } = result
        else {
            panic!("expected a paid consensus error");
        };

        assert!(
            consensus_error.to_string().contains("$creatorId"),
            "expected the error to mention $creatorId but got: {}",
            consensus_error
        );
    }

    /// From protocol version 14 the id commits to the identity contract
    /// nonce, so the same entropy no longer derives the id of the first
    /// profile: the second create is refused because an identity may only
    /// have one profile, not because its id is taken.
    #[tokio::test]
    async fn test_document_creation_should_fail_if_reusing_entropy() {
        run_document_creation_reusing_entropy_at_protocol_version(
            PlatformVersion::latest().protocol_version,
        )
        .await;
    }

    /// PROTOCOL_VERSION_13: the entropy alone derives the id, so reusing it
    /// asks for a document that is already present.
    #[tokio::test]
    async fn test_document_creation_should_fail_if_reusing_entropy_protocol_version_13() {
        run_document_creation_reusing_entropy_at_protocol_version(13).await;
    }

    async fn run_document_creation_reusing_entropy_at_protocol_version(
        protocol_version: dpp::version::ProtocolVersion,
    ) {
        let platform_version = PlatformVersion::get(protocol_version)
            .expect("expected platform version for the requested protocol_version");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let dashpay = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version)
            .expect("expected the dashpay system contract");
        let dashpay_contract = dashpay.clone();

        let profile = dashpay_contract
            .document_type_for_name("profile")
            .expect("expected a profile document type");

        assert!(profile.documents_mutable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = profile
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(profile, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        set_valid_profile_payment_addresses(&mut document, profile);

        document.set("avatarUrl", "http://test.com/bob.jpg".into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                profile,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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

        // Now let's create a second document with the same entropy

        let mut document = profile
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(profile, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        set_valid_profile_payment_addresses(&mut document, profile);

        document.set("avatarUrl", "http://test.com/coy.jpg".into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                profile,
                entropy.0,
                &key,
                3,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        if Document::document_id_depends_on_nonce(platform_version).expect("expected a version") {
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [PaidConsensusError {
                    error: ConsensusError::StateError(StateError::DuplicateUniqueIndexError { .. }),
                    ..
                }]
            );
        } else {
            assert_matches!(
                processing_result.execution_results().as_slice(),
                [PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::DocumentAlreadyPresentError { .. }
                    ),
                    ..
                }]
            );
        }

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    #[tokio::test]
    async fn test_document_creation_with_very_big_field() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let dashpay_contract_no_max_length = setup_contract(
            &platform.drive,
            "tests/supporting_files/contract/dashpay/dashpay-contract-no-max-length.json",
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let dashpay_contract = dashpay_contract_no_max_length.clone();

        let profile = dashpay_contract
            .document_type_for_name("profile")
            .expect("expected a profile document type");

        assert!(profile.documents_mutable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = profile
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(profile, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        set_valid_profile_payment_addresses(&mut document, profile);

        let max_field_size = platform_version.system_limits.max_field_value_size;
        let avatar_size = max_field_size + 1000;

        document.set(
            "avatar",
            Value::Bytes(
                rng.sample_iter(Standard)
                    .take(avatar_size as usize)
                    .collect(),
            ),
        );

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                profile,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");
        assert_eq!(
            processing_result.execution_results().first().unwrap(),
            &PaidConsensusError {
                item_index: None,
                error: ConsensusError::BasicError(BasicError::DocumentFieldMaxSizeExceededError(
                    DocumentFieldMaxSizeExceededError::new(
                        "avatar".to_string(),
                        avatar_size as u64,
                        max_field_size as u64
                    )
                )),
                actual_fees: FeeResult {
                    storage_fee: 11556000,
                    // the nonce derived id is billed 4 SHA-256 blocks instead of 2
                    // From protocol version 16 an identity signature also pays for hashing
                    // the transition's signable bytes, 99 blocks here (+495_100).
                    processing_fee: 1031240,
                    fee_refunds: FeeRefunds::default(),
                    removed_bytes_from_system: 0,
                    lifetime_storage_fees: Default::default(),
                    archive_fee: 43_544_250,
                },
                address_balance_changes: std::collections::BTreeMap::new()
            }
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    #[tokio::test]
    async fn test_document_creation_on_contested_unique_index() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity_1, signer_1, key_1) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.5));

        let (identity_2, signer_2, key_2) =
            setup_identity(&mut platform, 93, dash_to_credits!(0.5));

        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let dpns_contract = dpns.clone();

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a profile document type");

        assert!(!preorder.documents_mutable());
        assert!(preorder.documents_can_be_deleted());
        assert!(!preorder.documents_transferable().is_transferable());

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a profile document type");

        assert!(!domain.documents_mutable());
        assert!(domain.documents_can_be_deleted());
        assert!(domain.documents_transferable().is_transferable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_1
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut preorder_document_2 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_2.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_2
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut document_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document_1
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        let mut document_2 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_2.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document_2
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        document_1.set("parentDomainName", "dash".into());
        document_1.set("normalizedParentDomainName", "dash".into());
        document_1.set("label", "quantum".into());
        document_1.set("normalizedLabel", "quantum".into());
        document_1.set("records.identity", document_1.owner_id().into());
        document_1.set("subdomainRules.allowSubdomains", false.into());

        document_2.set("parentDomainName", "dash".into());
        document_2.set("normalizedParentDomainName", "dash".into());
        document_2.set("label", "quantum".into());
        document_2.set("normalizedLabel", "quantum".into());
        document_2.set("records.identity", document_2.owner_id().into());
        document_2.set("subdomainRules.allowSubdomains", false.into());

        let salt_1: [u8; 32] = rng.gen();
        let salt_2: [u8; 32] = rng.gen();

        let preorder_owner = preorder_document_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_1,
            preorder_owner,
            &salt_1,
            "quantum",
            "dash",
            platform_version,
        );
        let preorder_owner = preorder_document_2.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_2,
            preorder_owner,
            &salt_2,
            "quantum",
            "dash",
            platform_version,
        );

        document_1.set("preorderSalt", salt_1.into());
        document_2.set("preorderSalt", salt_2.into());

        let documents_batch_create_preorder_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_1,
                preorder,
                entropy.0,
                &key_1,
                2,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_1 =
            documents_batch_create_preorder_transition_1
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        let documents_batch_create_preorder_transition_2 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_2,
                preorder,
                entropy.0,
                &key_2,
                2,
                0,
                None,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_2 =
            documents_batch_create_preorder_transition_2
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        let documents_batch_create_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                document_1,
                domain,
                entropy.0,
                &key_1,
                3,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_1 = documents_batch_create_transition_1
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let documents_batch_create_transition_2 =
            BatchTransition::new_document_creation_transition_from_document(
                document_2,
                domain,
                entropy.0,
                &key_2,
                3,
                0,
                None,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_2 = documents_batch_create_transition_2
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![
                    documents_batch_create_serialized_preorder_transition_1.clone(),
                    documents_batch_create_serialized_preorder_transition_2.clone(),
                ],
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 2);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![
                    documents_batch_create_serialized_transition_1.clone(),
                    documents_batch_create_serialized_transition_2.clone(),
                ],
                &platform_state,
                &block_after_the_preorders(),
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 2);

        // Now let's run a query for the vote totals

        let config = PLATFORM_BINCODE_CONFIG;

        let dash_encoded = bincode::encode_to_vec(Value::Text("dash".to_string()), config)
            .expect("expected to encode the word dash");

        let quantum_encoded = bincode::encode_to_vec(Value::Text("quantum".to_string()), config)
            .expect("expected to encode the word quantum");

        let index_name = "parentNameAndLabel".to_string();

        let query_validation_result = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: index_name.clone(),
                            index_values: vec![dash_encoded.clone(), quantum_encoded.clone()],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: false,
                            start_at_identifier_info: None,
                            count: None,
                            prove: false,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = query_validation_result.version.expect("expected a version");

        let Some(
            get_contested_resource_vote_state_response_v0::Result::ContestedResourceContenders(
                get_contested_resource_vote_state_response_v0::ContestedResourceContenders {
                    contenders,
                    abstain_vote_tally,
                    lock_vote_tally,
                    finished_vote_info,
                },
            ),
        ) = result
        else {
            panic!("expected contenders")
        };

        assert_eq!(abstain_vote_tally, None);

        assert_eq!(lock_vote_tally, None);

        assert_eq!(finished_vote_info, None);

        assert_eq!(contenders.len(), 2);

        let first_contender = contenders.first().unwrap();

        let second_contender = contenders.last().unwrap();

        let first_contender_document = Document::from_bytes(
            first_contender
                .document
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        let second_contender_document = Document::from_bytes(
            second_contender
                .document
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        assert_ne!(first_contender_document, second_contender_document);

        assert_eq!(first_contender.identifier, identity_1.id().to_vec());

        assert_eq!(second_contender.identifier, identity_2.id().to_vec());

        assert_eq!(first_contender.vote_count, Some(0));

        assert_eq!(second_contender.vote_count, Some(0));

        let GetContestedResourceVoteStateResponse { version } = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: "parentNameAndLabel".to_string(),
                            index_values: vec![dash_encoded, quantum_encoded],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: true,
                            start_at_identifier_info: None,
                            count: None,
                            prove: true,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = version.expect("expected a version");

        let Some(get_contested_resource_vote_state_response_v0::Result::Proof(proof)) = result
        else {
            panic!("expected contenders")
        };

        let resolved_contested_document_vote_poll_drive_query =
            ResolvedContestedDocumentVotePollDriveQuery {
                vote_poll: ContestedDocumentResourceVotePollWithContractInfoAllowBorrowed {
                    contract: DataContractResolvedInfo::BorrowedDataContract(&dpns_contract),
                    document_type_name: domain.name().clone(),
                    index_name: index_name.clone(),
                    index_values: vec![
                        Value::Text("dash".to_string()),
                        Value::Text("quantum".to_string()),
                    ],
                },
                result_type: DocumentsAndVoteTally,
                offset: None,
                limit: None,
                start_at: None,
                allow_include_locked_and_abstaining_vote_tally: true,
            };

        let (_root_hash, result) = resolved_contested_document_vote_poll_drive_query
            .verify_vote_poll_vote_state_proof(proof.grovedb_proof.as_ref(), platform_version)
            .expect("expected to verify proof");

        let contenders = result.contenders;
        assert_eq!(contenders.len(), 2);

        let first_contender = contenders.first().unwrap();

        let second_contender = contenders.last().unwrap();

        let first_contender_document = Document::from_bytes(
            first_contender
                .serialized_document()
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        let second_contender_document = Document::from_bytes(
            second_contender
                .serialized_document()
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        assert_ne!(first_contender_document, second_contender_document);

        assert_eq!(first_contender.identity_id(), identity_1.id());

        assert_eq!(second_contender.identity_id(), identity_2.id());

        assert_eq!(first_contender.vote_tally(), Some(0));

        assert_eq!(second_contender.vote_tally(), Some(0));
    }

    #[tokio::test]
    async fn test_document_creation_on_contested_unique_index_should_fail_if_not_paying_for_it() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            network: Network::Mainnet,
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity_1, signer_1, key_1) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.5));

        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let dpns_contract = dpns.clone();

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a profile document type");

        assert!(!preorder.documents_mutable());
        assert!(preorder.documents_can_be_deleted());
        assert!(!preorder.documents_transferable().is_transferable());

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a profile document type");

        assert!(!domain.documents_mutable());
        assert!(domain.documents_can_be_deleted());
        assert!(domain.documents_transferable().is_transferable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_1
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut document_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");

        document_1.set("parentDomainName", "dash".into());
        document_1.set("normalizedParentDomainName", "dash".into());
        document_1.set("label", "quantum".into());
        document_1.set("normalizedLabel", "quantum".into());
        document_1.set("records.identity", document_1.owner_id().into());
        document_1.set("subdomainRules.allowSubdomains", false.into());

        let salt_1: [u8; 32] = rng.gen();

        let preorder_owner = preorder_document_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_1,
            preorder_owner,
            &salt_1,
            "quantum",
            "dash",
            platform_version,
        );

        document_1.set("preorderSalt", salt_1.into());

        let documents_batch_create_preorder_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_1,
                preorder,
                entropy.0,
                &key_1,
                2,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_1 =
            documents_batch_create_preorder_transition_1
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        document_1
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let owner_id = document_1.owner_id();
        let create_transition: DocumentCreateTransition = DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::from_document(
                &document_1,
                domain,
                None,
                3,
                platform_version,
                None,
            )
            .expect("expected a base transition"),
            entropy: entropy.0,
            data: document_1.clone().properties_consumed(),
            // Sending 0 balance that should not be valid
            prefunded_voting_balance: None,
        }
        .into();
        let documents_batch_inner_create_transition_1: BatchTransition = BatchTransitionV0 {
            owner_id,
            transitions: vec![create_transition.into()],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();
        let mut documents_batch_create_transition_1: StateTransition =
            documents_batch_inner_create_transition_1.into();
        documents_batch_create_transition_1
            .sign_external(&key_1, &signer_1, Some(|_, _| Ok(SecurityLevel::HIGH)))
            .await
            .expect("expected to sign");

        let documents_batch_create_serialized_transition_1 = documents_batch_create_transition_1
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_preorder_transition_1.clone()],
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 1);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition_1.clone()],
                &platform_state,
                &block_after_the_preorders(),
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
            .expect("expected to commit transaction");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentContestNotPaidForError(_)),
                ..
            }]
        );

        // Now let's run a query for the vote totals

        let config = PLATFORM_BINCODE_CONFIG;

        let dash_encoded = bincode::encode_to_vec(Value::Text("dash".to_string()), config)
            .expect("expected to encode the word dash");

        let quantum_encoded = bincode::encode_to_vec(Value::Text("quantum".to_string()), config)
            .expect("expected to encode the word quantum");

        let index_name = "parentNameAndLabel".to_string();

        let query_validation_result = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: index_name.clone(),
                            index_values: vec![dash_encoded.clone(), quantum_encoded.clone()],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: false,
                            start_at_identifier_info: None,
                            count: None,
                            prove: false,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = query_validation_result.version.expect("expected a version");

        let Some(
            get_contested_resource_vote_state_response_v0::Result::ContestedResourceContenders(
                get_contested_resource_vote_state_response_v0::ContestedResourceContenders {
                    contenders,
                    abstain_vote_tally,
                    lock_vote_tally,
                    finished_vote_info,
                },
            ),
        ) = result
        else {
            panic!("expected contenders")
        };

        assert_eq!(abstain_vote_tally, None);

        assert_eq!(lock_vote_tally, None);

        assert_eq!(finished_vote_info, None);

        assert_eq!(contenders.len(), 0);

        let drive_query =
            DriveDocumentQuery::new_primary_key_single_item_query(&dpns, domain, document_1.id());

        let documents = platform
            .drive
            .query_documents(drive_query, None, false, None, None)
            .expect("expected to get back documents")
            .documents_owned();

        assert!(documents.is_empty());
    }

    /// The index name in `prefunded_voting_balance` is what keys the vote poll,
    /// its stored info and its prefunded specialized balance, while the
    /// contested index tree the contender is actually inserted into always
    /// comes from the document type's contested index. A transition naming a
    /// different index than the one its document resolves to must therefore be
    /// rejected outright.
    #[tokio::test]
    async fn test_document_creation_on_contested_unique_index_should_fail_if_prefunding_another_index(
    ) {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            network: Network::Mainnet,
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity_1, signer_1, key_1) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.5));

        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let dpns_contract = dpns.clone();

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a preorder document type");

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a domain document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_1
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut document_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");

        document_1.set("parentDomainName", "dash".into());
        document_1.set("normalizedParentDomainName", "dash".into());
        document_1.set("label", "quantum".into());
        document_1.set("normalizedLabel", "quantum".into());
        document_1.set("records.identity", document_1.owner_id().into());
        document_1.set("subdomainRules.allowSubdomains", false.into());

        let salt_1: [u8; 32] = rng.gen();

        let preorder_owner = preorder_document_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_1,
            preorder_owner,
            &salt_1,
            "quantum",
            "dash",
            platform_version,
        );

        document_1.set("preorderSalt", salt_1.into());

        let documents_batch_create_preorder_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_1,
                preorder,
                entropy.0,
                &key_1,
                2,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_1 =
            documents_batch_create_preorder_transition_1
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        document_1
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let owner_id = document_1.owner_id();
        let create_transition: DocumentCreateTransition = DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::from_document(
                &document_1,
                domain,
                None,
                3,
                platform_version,
                None,
            )
            .expect("expected a base transition"),
            entropy: entropy.0,
            data: document_1.clone().properties_consumed(),
            // Paying the right amount, but for `identityId` instead of the
            // contested `parentNameAndLabel` index this document resolves to.
            prefunded_voting_balance: Some((
                "identityId".to_string(),
                platform_version
                    .fee_version
                    .vote_resolution_fund_fees
                    .contested_document_vote_resolution_fund_required_amount,
            )),
        }
        .into();
        let documents_batch_inner_create_transition_1: BatchTransition = BatchTransitionV0 {
            owner_id,
            transitions: vec![create_transition.into()],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();
        let mut documents_batch_create_transition_1: StateTransition =
            documents_batch_inner_create_transition_1.into();
        documents_batch_create_transition_1
            .sign_external(&key_1, &signer_1, Some(|_, _| Ok(SecurityLevel::HIGH)))
            .await
            .expect("expected to sign");

        let documents_batch_create_serialized_transition_1 = documents_batch_create_transition_1
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_preorder_transition_1.clone()],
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 1);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition_1.clone()],
                &platform_state,
                &block_after_the_preorders(),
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
            .expect("expected to commit transaction");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentContestIndexMismatchError(_)),
                ..
            }]
        );

        // The contest must not exist: no contender was added under the real
        // contested index, and no document was created.
        let config = PLATFORM_BINCODE_CONFIG;

        let dash_encoded = bincode::encode_to_vec(Value::Text("dash".to_string()), config)
            .expect("expected to encode the word dash");

        let quantum_encoded = bincode::encode_to_vec(Value::Text("quantum".to_string()), config)
            .expect("expected to encode the word quantum");

        let query_validation_result = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: "parentNameAndLabel".to_string(),
                            index_values: vec![dash_encoded, quantum_encoded],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: false,
                            start_at_identifier_info: None,
                            count: None,
                            prove: false,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = query_validation_result.version.expect("expected a version");

        let Some(
            get_contested_resource_vote_state_response_v0::Result::ContestedResourceContenders(
                get_contested_resource_vote_state_response_v0::ContestedResourceContenders {
                    contenders,
                    ..
                },
            ),
        ) = result
        else {
            panic!("expected contenders")
        };

        assert_eq!(contenders.len(), 0);

        let drive_query =
            DriveDocumentQuery::new_primary_key_single_item_query(&dpns, domain, document_1.id());

        let documents = platform
            .drive
            .query_documents(drive_query, None, false, None, None)
            .expect("expected to get back documents")
            .documents_owned();

        assert!(documents.is_empty());
    }

    /// The stored info of a contest — which carries its status and start time,
    /// and therefore drives the locked / joinable / already-a-contestant checks
    /// — is looked up under the vote poll built from the transition's own
    /// prefunded voting balance. Naming an index other than the contested one
    /// makes that lookup miss, so every one of those checks is skipped while
    /// the contender is still inserted into the real contest. This test pins
    /// the join window specifically.
    #[tokio::test]
    async fn test_contest_can_not_be_joined_after_the_join_window_by_prefunding_another_index() {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            network: Network::Mainnet,
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (_contender_1, _contender_2, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            platform_version,
        )
        .await;

        // Move past the window in which other contenders may still join.
        let after_join_window = platform_version
            .dpp
            .validation
            .voting
            .allow_other_contenders_time_mainnet_ms
            + 100_000;

        fast_forward_to_block(&platform, after_join_window, 900, 42, 0, false);

        let platform_state = platform.state.load();

        let mut rng = StdRng::seed_from_u64(11);

        let (identity_3, signer_3, key_3) =
            setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a preorder document type");

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a domain document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_3 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_3.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_3
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut document_3 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_3.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");

        document_3.set("parentDomainName", "dash".into());
        document_3.set("normalizedParentDomainName", "dash".into());
        document_3.set("label", "quantum".into());
        document_3.set("normalizedLabel", "quantum".into());
        document_3.set("records.identity", document_3.owner_id().into());
        document_3.set("subdomainRules.allowSubdomains", false.into());

        let salt_3: [u8; 32] = rng.gen();

        let preorder_owner = preorder_document_3.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_3,
            preorder_owner,
            &salt_3,
            "quantum",
            "dash",
            platform_version,
        );

        document_3.set("preorderSalt", salt_3.into());

        let preorder_transition_3 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_3,
                preorder,
                entropy.0,
                &key_3,
                2,
                0,
                None,
                &signer_3,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition")
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        document_3
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let owner_id = document_3.owner_id();
        let create_transition: DocumentCreateTransition = DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::from_document(
                &document_3,
                domain,
                None,
                3,
                platform_version,
                None,
            )
            .expect("expected a base transition"),
            entropy: entropy.0,
            data: document_3.clone().properties_consumed(),
            // Naming `identityId` instead of the contested `parentNameAndLabel`
            // makes the stored info of the running contest invisible to this
            // transition.
            prefunded_voting_balance: Some((
                "identityId".to_string(),
                platform_version
                    .fee_version
                    .vote_resolution_fund_fees
                    .contested_document_vote_resolution_fund_required_amount,
            )),
        }
        .into();
        let inner_transition_3: BatchTransition = BatchTransitionV0 {
            owner_id,
            transitions: vec![create_transition.into()],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();
        let mut domain_transition_3: StateTransition = inner_transition_3.into();
        domain_transition_3
            .sign_external(&key_3, &signer_3, Some(|_, _| Ok(SecurityLevel::HIGH)))
            .await
            .expect("expected to sign");

        let domain_transition_3 = domain_transition_3
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let block_info = BlockInfo {
            time_ms: after_join_window + 3000,
            height: 901,
            core_height: 42,
            epoch: Default::default(),
        };

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![preorder_transition_3],
                &platform_state,
                &block_info,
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 1);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![domain_transition_3],
                &platform_state,
                &block_info,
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
            .expect("expected to commit transaction");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [PaidConsensusError {
                error: ConsensusError::StateError(StateError::DocumentContestIndexMismatchError(_)),
                ..
            }]
        );

        // The contest still has exactly its two original contenders.
        let config = PLATFORM_BINCODE_CONFIG;

        let dash_encoded = bincode::encode_to_vec(Value::Text("dash".to_string()), config)
            .expect("expected to encode the word dash");

        let quantum_encoded = bincode::encode_to_vec(Value::Text("quantum".to_string()), config)
            .expect("expected to encode the word quantum");

        let query_validation_result = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: "parentNameAndLabel".to_string(),
                            index_values: vec![dash_encoded, quantum_encoded],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: false,
                            start_at_identifier_info: None,
                            count: None,
                            prove: false,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = query_validation_result.version.expect("expected a version");

        let Some(
            get_contested_resource_vote_state_response_v0::Result::ContestedResourceContenders(
                get_contested_resource_vote_state_response_v0::ContestedResourceContenders {
                    contenders,
                    ..
                },
            ),
        ) = result
        else {
            panic!("expected contenders")
        };

        assert_eq!(
            contenders.len(),
            2,
            "the contest must not have gained a contender after its join window closed"
        );
    }

    #[tokio::test]
    async fn test_document_creation_on_contested_unique_index_should_not_fail_if_not_paying_for_it_on_testnet_before_epoch_2080(
    ) {
        let platform_version = PlatformVersion::latest();
        let platform_config = PlatformConfig {
            network: Testnet,
            ..Default::default()
        };
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity_1, signer_1, key_1) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.5));

        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let dpns_contract = dpns.clone();

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a profile document type");

        assert!(!preorder.documents_mutable());
        assert!(preorder.documents_can_be_deleted());
        assert!(!preorder.documents_transferable().is_transferable());

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a profile document type");

        assert!(!domain.documents_mutable());
        assert!(domain.documents_can_be_deleted());
        assert!(domain.documents_transferable().is_transferable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_1
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut document_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");

        document_1.set("parentDomainName", "dash".into());
        document_1.set("normalizedParentDomainName", "dash".into());
        document_1.set("label", "quantum".into());
        document_1.set("normalizedLabel", "quantum".into());
        document_1.set("records.identity", document_1.owner_id().into());
        document_1.set("subdomainRules.allowSubdomains", false.into());

        let salt_1: [u8; 32] = rng.gen();

        let preorder_owner = preorder_document_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_1,
            preorder_owner,
            &salt_1,
            "quantum",
            "dash",
            platform_version,
        );

        document_1.set("preorderSalt", salt_1.into());

        let documents_batch_create_preorder_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_1,
                preorder,
                entropy.0,
                &key_1,
                2,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_1 =
            documents_batch_create_preorder_transition_1
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        document_1
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");
        let owner_id = document_1.owner_id();
        let create_transition: DocumentCreateTransition = DocumentCreateTransitionV0 {
            base: DocumentBaseTransition::from_document(
                &document_1,
                domain,
                None,
                3,
                platform_version,
                None,
            )
            .expect("expected a base transition"),
            entropy: entropy.0,
            data: document_1.clone().properties_consumed(),
            prefunded_voting_balance: None,
        }
        .into();
        let documents_batch_inner_create_transition_1: BatchTransition = BatchTransitionV0 {
            owner_id,
            transitions: vec![create_transition.into()],
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();
        let mut documents_batch_create_transition_1: StateTransition =
            documents_batch_inner_create_transition_1.into();
        documents_batch_create_transition_1
            .sign_external(&key_1, &signer_1, Some(|_, _| Ok(SecurityLevel::HIGH)))
            .await
            .expect("expected to sign");

        let documents_batch_create_serialized_transition_1 = documents_batch_create_transition_1
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_preorder_transition_1.clone()],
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 1);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition_1.clone()],
                &platform_state,
                &block_after_the_preorders(),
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
            .expect("expected to commit transaction");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        // Now let's run a query for the vote totals

        let config = PLATFORM_BINCODE_CONFIG;

        let dash_encoded = bincode::encode_to_vec(Value::Text("dash".to_string()), config)
            .expect("expected to encode the word dash");

        let quantum_encoded = bincode::encode_to_vec(Value::Text("quantum".to_string()), config)
            .expect("expected to encode the word quantum");

        let index_name = "parentNameAndLabel".to_string();

        let query_validation_result = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: index_name.clone(),
                            index_values: vec![dash_encoded.clone(), quantum_encoded.clone()],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: false,
                            start_at_identifier_info: None,
                            count: None,
                            prove: false,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = query_validation_result.version.expect("expected a version");

        let Some(
            get_contested_resource_vote_state_response_v0::Result::ContestedResourceContenders(
                get_contested_resource_vote_state_response_v0::ContestedResourceContenders {
                    contenders,
                    abstain_vote_tally,
                    lock_vote_tally,
                    finished_vote_info,
                },
            ),
        ) = result
        else {
            panic!("expected contenders")
        };

        assert_eq!(abstain_vote_tally, None);

        assert_eq!(lock_vote_tally, None);

        assert_eq!(finished_vote_info, None);

        assert_eq!(contenders.len(), 0); // no contenders should have been created the document should just exist

        let drive_query =
            DriveDocumentQuery::new_primary_key_single_item_query(&dpns, domain, document_1.id());

        let documents = platform
            .drive
            .query_documents(drive_query, None, false, None, None)
            .expect("expected to get back documents")
            .documents_owned();

        assert!(!documents.is_empty());
    }

    /// A contested and a non-contested create of one owner that reuse an
    /// entropy. While the id derived from the entropy alone the two shared an
    /// id: state validation v1 (up to protocol version 13) accepts both,
    /// because it only probes contested storage for contested creates, and the
    /// one id ends up in primary and in contested storage; state validation v2
    /// was added to refuse the second create. With the id committing to the
    /// identity contract nonce the two no longer collide at all: every create
    /// gets an id of its own and both are accepted.
    #[tokio::test]
    async fn should_give_contested_and_non_contested_creates_reusing_entropy_their_own_ids() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);
        let non_contested_label = "quantumcomputingnow1";
        let non_contested_normalized_label = "quantumc0mput1ngn0w1";

        let platform_state = platform.state.load();

        let (identity_1, signer_1, key_1) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.5));

        let (identity_2, signer_2, key_2) =
            setup_identity(&mut platform, 93, dash_to_credits!(0.5));

        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let dpns_contract = dpns.clone();

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a profile document type");

        assert!(!preorder.documents_mutable());
        assert!(preorder.documents_can_be_deleted());
        assert!(!preorder.documents_transferable().is_transferable());

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a profile document type");

        assert!(!domain.documents_mutable());
        assert!(domain.documents_can_be_deleted());
        assert!(domain.documents_transferable().is_transferable());

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_1
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let mut preorder_document_2 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_2.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_2
            .set_id_for_creation(preorder, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        let new_entropy = Bytes32::random_with_rng(&mut rng);

        let another_entropy = Bytes32::random_with_rng(&mut rng);

        let mut preorder_document_3_on_identity_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                new_entropy, //change entropy here
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_3_on_identity_1
            .set_id_for_creation(preorder, &new_entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        let mut preorder_document_4_on_identity_1 = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                another_entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        preorder_document_4_on_identity_1
            .set_id_for_creation(preorder, &another_entropy.0, 4, platform_version)
            .expect("expected to set the document id");

        let mut document_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document_1
            .set_id_for_creation(domain, &entropy.0, 5, platform_version)
            .expect("expected to set the document id");

        let mut document_2 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_2.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document_2
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        let mut document_3_on_identity_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy, //same entropy
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document_3_on_identity_1
            .set_id_for_creation(domain, &entropy.0, 6, platform_version)
            .expect("expected to set the document id");

        let mut document_4_on_identity_1 = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document_4_on_identity_1
            .set_id_for_creation(domain, &entropy.0, 7, platform_version)
            .expect("expected to set the document id");

        document_1.set("parentDomainName", "dash".into());
        document_1.set("normalizedParentDomainName", "dash".into());
        document_1.set("label", "quantum".into());
        document_1.set("normalizedLabel", "quantum".into());
        document_1.set("records.identity", document_1.owner_id().into());
        document_1.set("subdomainRules.allowSubdomains", false.into());

        document_2.set("parentDomainName", "dash".into());
        document_2.set("normalizedParentDomainName", "dash".into());
        document_2.set("label", "quantum".into());
        document_2.set("normalizedLabel", "quantum".into());
        document_2.set("records.identity", document_2.owner_id().into());
        document_2.set("subdomainRules.allowSubdomains", false.into());

        document_3_on_identity_1.set("parentDomainName", "dash".into());
        document_3_on_identity_1.set("normalizedParentDomainName", "dash".into());
        document_3_on_identity_1.set("label", "cry".into());
        document_3_on_identity_1.set("normalizedLabel", "cry".into());
        document_3_on_identity_1.set(
            "records.identity",
            document_3_on_identity_1.owner_id().into(),
        );
        document_3_on_identity_1.set("subdomainRules.allowSubdomains", false.into());

        document_4_on_identity_1.set("parentDomainName", "dash".into());
        document_4_on_identity_1.set("normalizedParentDomainName", "dash".into());
        document_4_on_identity_1.set("label", non_contested_label.into());
        document_4_on_identity_1.set("normalizedLabel", non_contested_normalized_label.into());
        document_4_on_identity_1.set(
            "records.identity",
            document_4_on_identity_1.owner_id().into(),
        );
        document_4_on_identity_1.set("subdomainRules.allowSubdomains", false.into());

        assert_ne!(document_1.id(), document_3_on_identity_1.id());
        assert_ne!(document_1.id(), document_4_on_identity_1.id());
        assert!(domain
            .prefunded_voting_balance_for_document(&document_1, platform_version)
            .expect("expected to classify the contested document")
            .is_some());
        assert!(domain
            .prefunded_voting_balance_for_document(&document_4_on_identity_1, platform_version)
            .expect("expected to classify the non-contested document")
            .is_none());

        let salt_1: [u8; 32] = rng.gen();
        let salt_2: [u8; 32] = rng.gen();
        let salt_3: [u8; 32] = rng.gen();
        let salt_4: [u8; 32] = rng.gen();

        let preorder_owner = preorder_document_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_1,
            preorder_owner,
            &salt_1,
            "quantum",
            "dash",
            platform_version,
        );
        let preorder_owner = preorder_document_2.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_2,
            preorder_owner,
            &salt_2,
            "quantum",
            "dash",
            platform_version,
        );
        let preorder_owner = preorder_document_3_on_identity_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_3_on_identity_1,
            preorder_owner,
            &salt_3,
            "cry",
            "dash",
            platform_version,
        );
        let preorder_owner = preorder_document_4_on_identity_1.owner_id();
        set_dpns_preorder_hashes(
            &mut preorder_document_4_on_identity_1,
            preorder_owner,
            &salt_4,
            &non_contested_normalized_label,
            "dash",
            platform_version,
        );

        document_1.set("preorderSalt", salt_1.into());
        document_2.set("preorderSalt", salt_2.into());
        document_3_on_identity_1.set("preorderSalt", salt_3.into());
        document_4_on_identity_1.set("preorderSalt", salt_4.into());

        let documents_batch_create_preorder_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_1,
                preorder,
                entropy.0,
                &key_1,
                2,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_1 =
            documents_batch_create_preorder_transition_1
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        let documents_batch_create_preorder_transition_2 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_2,
                preorder,
                entropy.0,
                &key_2,
                2,
                0,
                None,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_2 =
            documents_batch_create_preorder_transition_2
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        let documents_batch_create_preorder_transition_3 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_3_on_identity_1,
                preorder,
                new_entropy.0,
                &key_1,
                3,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_3 =
            documents_batch_create_preorder_transition_3
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        let documents_batch_create_preorder_transition_4 =
            BatchTransition::new_document_creation_transition_from_document(
                preorder_document_4_on_identity_1,
                preorder,
                another_entropy.0,
                &key_1,
                4,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_preorder_transition_4 =
            documents_batch_create_preorder_transition_4
                .serialize_to_bytes()
                .expect("expected documents batch serialized state transition");

        let documents_batch_create_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                document_1,
                domain,
                entropy.0,
                &key_1,
                5,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_1 = documents_batch_create_transition_1
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let documents_batch_create_transition_2 =
            BatchTransition::new_document_creation_transition_from_document(
                document_2,
                domain,
                entropy.0,
                &key_2,
                3,
                0,
                None,
                &signer_2,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_2 = documents_batch_create_transition_2
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let documents_batch_create_transition_3 =
            BatchTransition::new_document_creation_transition_from_document(
                document_3_on_identity_1,
                domain,
                entropy.0,
                &key_1,
                6,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_3 = documents_batch_create_transition_3
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let documents_batch_create_transition_4 =
            BatchTransition::new_document_creation_transition_from_document(
                document_4_on_identity_1,
                domain,
                entropy.0,
                &key_1,
                7,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_4 = documents_batch_create_transition_4
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![
                    documents_batch_create_serialized_preorder_transition_1.clone(),
                    documents_batch_create_serialized_preorder_transition_2.clone(),
                    documents_batch_create_serialized_preorder_transition_3.clone(),
                    documents_batch_create_serialized_preorder_transition_4.clone(),
                ],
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 4);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![
                    documents_batch_create_serialized_transition_1.clone(),
                    documents_batch_create_serialized_transition_2.clone(),
                ],
                &platform_state,
                &block_after_the_preorders(),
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
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 2);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition_3.clone()],
                &platform_state,
                &block_after_the_preorders(),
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
            .expect("expected to commit transaction");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition_4],
                &platform_state,
                &block_after_the_preorders(),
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

        // Now let's run a query for the vote totals

        let config = PLATFORM_BINCODE_CONFIG;

        let dash_encoded = bincode::encode_to_vec(Value::Text("dash".to_string()), config)
            .expect("expected to encode the word dash");

        let quantum_encoded = bincode::encode_to_vec(Value::Text("quantum".to_string()), config)
            .expect("expected to encode the word quantum");

        let index_name = "parentNameAndLabel".to_string();

        let query_validation_result = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: index_name.clone(),
                            index_values: vec![dash_encoded.clone(), quantum_encoded.clone()],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: false,
                            start_at_identifier_info: None,
                            count: None,
                            prove: false,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = query_validation_result.version.expect("expected a version");

        let Some(
            get_contested_resource_vote_state_response_v0::Result::ContestedResourceContenders(
                get_contested_resource_vote_state_response_v0::ContestedResourceContenders {
                    contenders,
                    abstain_vote_tally,
                    lock_vote_tally,
                    finished_vote_info,
                },
            ),
        ) = result
        else {
            panic!("expected contenders")
        };

        assert_eq!(abstain_vote_tally, None);

        assert_eq!(lock_vote_tally, None);

        assert_eq!(finished_vote_info, None);

        assert_eq!(contenders.len(), 2);

        let first_contender = contenders.first().unwrap();

        let second_contender = contenders.last().unwrap();

        let first_contender_document = Document::from_bytes(
            first_contender
                .document
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        let second_contender_document = Document::from_bytes(
            second_contender
                .document
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        assert_ne!(first_contender_document, second_contender_document);

        assert_eq!(first_contender.identifier, identity_1.id().to_vec());

        assert_eq!(second_contender.identifier, identity_2.id().to_vec());

        assert_eq!(first_contender.vote_count, Some(0));

        assert_eq!(second_contender.vote_count, Some(0));

        let GetContestedResourceVoteStateResponse { version } = platform
            .query_contested_resource_vote_state(
                GetContestedResourceVoteStateRequest {
                    version: Some(get_contested_resource_vote_state_request::Version::V0(
                        GetContestedResourceVoteStateRequestV0 {
                            contract_id: dpns_contract.id().to_vec(),
                            document_type_name: domain.name().clone(),
                            index_name: "parentNameAndLabel".to_string(),
                            index_values: vec![dash_encoded, quantum_encoded],
                            result_type: ResultType::DocumentsAndVoteTally as i32,
                            allow_include_locked_and_abstaining_vote_tally: true,
                            start_at_identifier_info: None,
                            count: None,
                            prove: true,
                        },
                    )),
                },
                &platform_state,
                platform_version,
            )
            .expect("expected to execute query")
            .into_data()
            .expect("expected query to be valid");

        let get_contested_resource_vote_state_response::Version::V0(
            GetContestedResourceVoteStateResponseV0 {
                metadata: _,
                result,
            },
        ) = version.expect("expected a version");

        let Some(get_contested_resource_vote_state_response_v0::Result::Proof(proof)) = result
        else {
            panic!("expected contenders")
        };

        let resolved_contested_document_vote_poll_drive_query =
            ResolvedContestedDocumentVotePollDriveQuery {
                vote_poll: ContestedDocumentResourceVotePollWithContractInfoAllowBorrowed {
                    contract: DataContractResolvedInfo::BorrowedDataContract(&dpns_contract),
                    document_type_name: domain.name().clone(),
                    index_name: index_name.clone(),
                    index_values: vec![
                        Value::Text("dash".to_string()),
                        Value::Text("quantum".to_string()),
                    ],
                },
                result_type: DocumentsAndVoteTally,
                offset: None,
                limit: None,
                start_at: None,
                allow_include_locked_and_abstaining_vote_tally: true,
            };

        let (_root_hash, result) = resolved_contested_document_vote_poll_drive_query
            .verify_vote_poll_vote_state_proof(proof.grovedb_proof.as_ref(), platform_version)
            .expect("expected to verify proof");

        let contenders = result.contenders;
        assert_eq!(contenders.len(), 2);

        let first_contender = contenders.first().unwrap();

        let second_contender = contenders.last().unwrap();

        let first_contender_document = Document::from_bytes(
            first_contender
                .serialized_document()
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        let second_contender_document = Document::from_bytes(
            second_contender
                .serialized_document()
                .as_ref()
                .expect("expected a document")
                .as_slice(),
            domain,
            platform_version,
        )
        .expect("expected to get document");

        assert_ne!(first_contender_document, second_contender_document);

        assert_eq!(first_contender.identity_id(), identity_1.id());

        assert_eq!(second_contender.identity_id(), identity_2.id());

        assert_eq!(first_contender.vote_tally(), Some(0));

        assert_eq!(second_contender.vote_tally(), Some(0));
    }

    /// PROTOCOL_VERSION_13 twin of the collision regression above. v13 keeps
    /// document create state validation 1, which probes contested storage
    /// only for contested creates, so the same non-contested create is
    /// accepted and both storages end up holding the id. Pinned so the replay
    /// boundary stays explicit: v13 history must keep accepting it, v14
    /// rejects it.
    #[tokio::test]
    async fn should_accept_reused_entropy_for_contested_and_non_contested_creates_at_protocol_13() {
        let platform_version = PlatformVersion::get(13).expect("expected platform version 13");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);
        let contested_label = "quantum";
        let non_contested_label = "quantumcomputingnow1";
        let non_contested_normalized_label = "quantumc0mput1ngn0w1";

        let platform_state = platform.state.load();

        let (identity_1, signer_1, key_1) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.5));

        let dpns = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let dpns_contract = dpns.clone();

        let preorder = dpns_contract
            .document_type_for_name("preorder")
            .expect("expected a preorder document type");

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a domain document type");

        // The shared entropy makes both domain documents derive the same id.
        let entropy = Bytes32::random_with_rng(&mut rng);
        let non_contested_preorder_entropy = Bytes32::random_with_rng(&mut rng);

        let mut contested_preorder_document = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        contested_preorder_document
            .set_id_for_creation(preorder, &entropy.0, 1, platform_version)
            .expect("expected to set the document id");

        let mut non_contested_preorder_document = preorder
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                non_contested_preorder_entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        non_contested_preorder_document
            .set_id_for_creation(
                preorder,
                &non_contested_preorder_entropy.0,
                2,
                platform_version,
            )
            .expect("expected to set the document id");

        let mut contested_document = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        contested_document
            .set_id_for_creation(domain, &entropy.0, 3, platform_version)
            .expect("expected to set the document id");

        let mut non_contested_document = domain
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity_1.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        non_contested_document
            .set_id_for_creation(domain, &entropy.0, 4, platform_version)
            .expect("expected to set the document id");

        for (document, label, normalized_label) in [
            (&mut contested_document, contested_label, contested_label),
            (
                &mut non_contested_document,
                non_contested_label,
                non_contested_normalized_label,
            ),
        ] {
            let owner_id = document.owner_id();
            document.set("parentDomainName", "dash".into());
            document.set("normalizedParentDomainName", "dash".into());
            document.set("label", label.into());
            document.set("normalizedLabel", normalized_label.into());
            document.set("records.identity", owner_id.into());
            document.set("subdomainRules.allowSubdomains", false.into());
        }

        let colliding_document_id = contested_document.id();
        assert_eq!(colliding_document_id, non_contested_document.id());
        assert!(domain
            .prefunded_voting_balance_for_document(&contested_document, platform_version)
            .expect("expected to classify the contested document")
            .is_some());
        assert!(domain
            .prefunded_voting_balance_for_document(&non_contested_document, platform_version)
            .expect("expected to classify the non-contested document")
            .is_none());

        let contested_salt: [u8; 32] = rng.gen();
        let non_contested_salt: [u8; 32] = rng.gen();

        let preorder_owner = contested_preorder_document.owner_id();
        set_dpns_preorder_hashes(
            &mut contested_preorder_document,
            preorder_owner,
            &contested_salt,
            contested_label,
            "dash",
            platform_version,
        );
        let preorder_owner = non_contested_preorder_document.owner_id();
        set_dpns_preorder_hashes(
            &mut non_contested_preorder_document,
            preorder_owner,
            &non_contested_salt,
            non_contested_normalized_label,
            "dash",
            platform_version,
        );
        contested_document.set("preorderSalt", contested_salt.into());
        non_contested_document.set("preorderSalt", non_contested_salt.into());

        let contested_preorder_transition =
            BatchTransition::new_document_creation_transition_from_document(
                contested_preorder_document,
                preorder,
                entropy.0,
                &key_1,
                1,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expected to create the contested preorder transition")
            .serialize_to_bytes()
            .expect("expected to serialize the contested preorder transition");

        let non_contested_preorder_transition =
            BatchTransition::new_document_creation_transition_from_document(
                non_contested_preorder_document,
                preorder,
                non_contested_preorder_entropy.0,
                &key_1,
                2,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expected to create the non-contested preorder transition")
            .serialize_to_bytes()
            .expect("expected to serialize the non-contested preorder transition");

        let contested_domain_transition =
            BatchTransition::new_document_creation_transition_from_document(
                contested_document,
                domain,
                entropy.0,
                &key_1,
                3,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expected to create the contested domain transition")
            .serialize_to_bytes()
            .expect("expected to serialize the contested domain transition");

        let non_contested_domain_transition =
            BatchTransition::new_document_creation_transition_from_document(
                non_contested_document,
                domain,
                entropy.0,
                &key_1,
                4,
                0,
                None,
                &signer_1,
                platform_version,
                None,
            )
            .await
            .expect("expected to create the non-contested domain transition")
            .serialize_to_bytes()
            .expect("expected to serialize the non-contested domain transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![
                    contested_preorder_transition,
                    non_contested_preorder_transition,
                ],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the preorders");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 2);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![contested_domain_transition],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the contested create");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        assert_eq!(processing_result.valid_count(), 1);

        // v13 does not probe contested storage for a non-contested create,
        // so the contender's id is accepted into primary storage as well.
        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![non_contested_domain_transition],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the non-contested create");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [SuccessfulExecution { .. }]
        );

        let (contested_storage_holds_id, _) = has_contested_document_with_document_id(
            &platform.drive,
            &dpns_contract,
            domain,
            colliding_document_id,
            None,
            None,
            platform_version,
        )
        .expect("expected to probe contested storage");

        assert!(
            contested_storage_holds_id,
            "the contender must still be live while its id is also in primary storage"
        );
    }

    #[tokio::test]
    async fn test_that_a_contested_document_can_not_be_added_to_after_a_week() {
        run_contested_document_can_not_be_added_to_after_a_week_at_protocol_version(
            PlatformVersion::latest().protocol_version,
        )
        .await;
    }

    /// PROTOCOL_VERSION_13: the join check reads the generic join window there too; the
    /// target contract's window of a moderation election is read only from 14 on.
    #[tokio::test]
    async fn should_refuse_joining_a_contest_after_the_join_window_protocol_version_13() {
        run_contested_document_can_not_be_added_to_after_a_week_at_protocol_version(13).await;
    }

    async fn run_contested_document_can_not_be_added_to_after_a_week_at_protocol_version(
        protocol_version: dpp::version::ProtocolVersion,
    ) {
        let platform_version = PlatformVersion::get(protocol_version)
            .expect("expected platform version for the requested protocol_version");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (contender_1, contender_2, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;

        perform_votes_multi(
            &mut platform,
            dpns_contract.as_ref(),
            vec![
                (TowardsIdentity(contender_1.id()), 50),
                (TowardsIdentity(contender_2.id()), 5),
                (ResourceVoteChoice::Abstain, 10),
                (ResourceVoteChoice::Lock, 3),
            ],
            "quantum",
            10,
            None,
            platform_version,
        )
        .await;

        let max_join_time = platform_version
            .dpp
            .validation
            .voting
            .allow_other_contenders_time_testing_ms;

        fast_forward_to_block(&platform, max_join_time / 2, 900, 42, 0, false);

        let platform_state = platform.state.load();

        let _contender_3 = add_contender_to_dpns_name_contest(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            None, // this should succeed, as we are under a week
            platform_version,
        )
        .await;

        let time_now = platform_version
            .dpp
            .validation
            .voting
            .allow_other_contenders_time_testing_ms
            + 100;

        fast_forward_to_block(&platform, time_now, 900, 42, 0, false); //more than a week, less than 2 weeks

        let platform_state = platform.state.load();

        // We expect this to fail

        let time_started = 0;

        let extra_time_used = 3000; // add_contender_to_dpns_name_contest uses this extra time

        let expected_error_message = format!(
            "Document Contest for vote_poll ContestedDocumentResourceVotePoll {{ contract_id: GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec, document_type_name: domain, index_name: parentNameAndLabel, index_values: [string dash, string quantum] }} is not joinable V0(ContestedDocumentVotePollStoredInfoV0 {{ finalized_events: [], vote_poll_status: Started(BlockInfo {{ time_ms: {}, height: 1, core_height: 0, epoch: 0 }}), locked_count: 0 }}), it started {} and it is now {}, and you can only join for {}",
            time_started + extra_time_used,
            time_started + extra_time_used,
            time_now + extra_time_used,
            max_join_time
        );

        let _contender_4 = add_contender_to_dpns_name_contest(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            Some(expected_error_message.as_str()), // this should fail, as we are over a week
            platform_version,
        )
        .await;
    }

    #[tokio::test]
    async fn test_that_a_contest_can_not_be_joined_twice_by_the_same_identity() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (
            (
                _contender_1,
                contender_1_signer,
                contender_1_key,
                _preorder_document_1,
                (mut document_1, _entropy),
            ),
            (_contender_2, _, _, _, _),
            dpns_contract,
        ) = create_dpns_name_contest_give_key_info(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;

        let domain = dpns_contract
            .document_type_for_name("domain")
            .expect("expected a profile document type");

        let mut rng = StdRng::seed_from_u64(89);

        let different_entropy = Bytes32::random_with_rng(&mut rng);

        document_1.set_id(Document::generate_document_id_v0(
            dpns_contract.id_ref(),
            document_1.owner_id_ref(),
            domain.name(),
            different_entropy.as_slice(),
        ));

        let documents_batch_create_transition_1 =
            BatchTransition::new_document_creation_transition_from_document(
                document_1,
                domain,
                different_entropy.0,
                &contender_1_key,
                4,
                0,
                None,
                &contender_1_signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition_1 = documents_batch_create_transition_1
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition_1.clone()],
                &platform_state,
                &BlockInfo::default_with_time(
                    &platform_state
                        .last_committed_block_time_ms()
                        .unwrap_or_default()
                        + 3000,
                ),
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
            .expect("expected to commit transaction");

        let result = processing_result.into_execution_results().remove(0);

        let PaidConsensusError {
            error: consensus_error,
            ..
        } = result
        else {
            panic!("expected a paid consensus error");
        };
        assert_eq!(consensus_error.to_string(), "An Identity with the id BjNejy4r9QAvLHpQ9Yq6yRMgNymeGZ46d48fJxJbMrfW is already a contestant for the vote_poll ContestedDocumentResourceVotePoll { contract_id: GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec, document_type_name: domain, index_name: parentNameAndLabel, index_values: [string dash, string quantum] }");
    }

    /// The fund a contest's prefunded specialized balance holds
    fn dpns_name_contest_fund(
        platform: &TempPlatform<MockCoreRPCLike>,
        dpns_contract: &DataContract,
        name: &str,
        platform_version: &PlatformVersion,
    ) -> Credits {
        let specialized_balance_id = dpns_name_vote_poll(dpns_contract, name)
            .specialized_balance_id()
            .expect("expected the specialized balance id");
        platform
            .drive
            .fetch_prefunded_specialized_balance(
                specialized_balance_id.to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch the contest's fund")
            .expect("expected the contest to have a fund")
    }

    /// What `contender` holds
    fn balance_of(
        platform: &TempPlatform<MockCoreRPCLike>,
        contender: &Identity,
        platform_version: &PlatformVersion,
    ) -> Credits {
        platform
            .drive
            .fetch_identity_balance(contender.id().to_buffer(), None, platform_version)
            .expect("expected to fetch the contender's balance")
            .expect("expected the contender to have a balance")
    }

    /// Asserts `join` succeeded charging the contender `fund` beside the fees of its document
    fn assert_joined_paying(
        platform: &TempPlatform<MockCoreRPCLike>,
        join: DpnsContenderJoin,
        fund: Credits,
        platform_version: &PlatformVersion,
    ) {
        let DpnsContenderJoin {
            contender,
            balance_before_create,
            result,
        } = join;
        let SuccessfulExecution { fee_result, .. } = result else {
            panic!("expected the contender to join, got {result:?}");
        };
        // From protocol version 15 the join consumes the contender's preorder, which refunds
        // nothing (it expires), though the check reads the refund to hold either way
        let preorder_refund = fee_result
            .fee_refunds
            .calculate_refunds_amount_for_identity(contender.id())
            .unwrap_or_default();
        assert_eq!(
            balance_before_create - balance_of(platform, &contender, platform_version),
            fund + fee_result.total_base_fee() - preorder_refund,
            "the contender pays the fund to join and the fees of its document"
        );
    }

    /// Asserts `join` was refused, paid, for stating `paid` where the contest takes `expected`
    fn assert_refused_for_underpaying(join: DpnsContenderJoin, expected: Credits, paid: Credits) {
        let PaidConsensusError {
            error: ConsensusError::StateError(StateError::DocumentContestNotPaidForError(error)),
            ..
        } = join.result
        else {
            panic!(
                "expected the contest not to be paid for, got {:?}",
                join.result
            );
        };
        assert_eq!(error.expected_amount(), expected);
        assert_eq!(error.paid_amount(), paid);
    }

    /// The fund a contender pays doubles once the contest holds 250 contenders: from then, a
    /// contender stating the contested document fund is refused, paid, with the fund it has to
    /// pay, and one stating twice it joins and pays it into the contest's fund
    #[tokio::test]
    async fn should_double_the_fund_a_contender_pays_once_a_contest_holds_250_contenders() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;
        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);

        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            250,
            platform_version,
        );
        let contest_fund =
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version);

        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            Some(fund),
            platform_version,
        )
        .await;
        assert_refused_for_underpaying(join, 2 * fund, fund);
        assert_eq!(
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version),
            contest_fund
        );

        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            Some(2 * fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, 2 * fund, platform_version);
        assert_eq!(
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version),
            contest_fund + 2 * fund
        );
    }

    /// PROTOCOL_VERSION_13: every contender pays the same fund, however many the contest holds
    #[tokio::test]
    async fn should_double_the_fund_a_contender_pays_once_a_contest_holds_250_contenders_protocol_version_13(
    ) {
        let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;
        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);

        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            250,
            platform_version,
        );
        let contest_fund =
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version);

        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            Some(fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, fund, platform_version);
        assert_eq!(
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version),
            contest_fund + fund
        );
    }

    /// A contender states the most it pays: it is charged the fund to join, and what it stated
    /// beyond that stays with it
    #[tokio::test]
    async fn should_charge_a_contender_the_fund_to_join_and_leave_it_the_rest() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;
        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);
        let contest_fund =
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version);

        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            Some(fund + fund / 2),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, fund, platform_version);
        assert_eq!(
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version),
            contest_fund + fund
        );

        // Holding 300 contenders the contest takes four times its fund
        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            300,
            platform_version,
        );
        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            Some(10 * fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, 4 * fund, platform_version);
        assert_eq!(
            dpns_name_contest_fund(&platform, &dpns_contract, "quantum", platform_version),
            contest_fund + 5 * fund
        );
    }

    /// The 250th contender, joining a contest holding 249, still pays the contest's fund
    #[tokio::test]
    async fn should_let_the_250th_contender_join_for_the_contest_fund() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;
        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);

        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            249,
            platform_version,
        );
        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            Some(fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, fund, platform_version);
    }

    /// The first contender of a contest pays its fund too: one stating less is refused, paid,
    /// with the fund, and opens no contest
    #[tokio::test]
    async fn should_refuse_a_contender_opening_a_contest_for_less_than_its_fund() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let dpns_contract = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(platform_version)
            .expect("expected the dpns system contract");
        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);

        let platform_state = platform.state.load();
        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "sapphire",
            Some(fund - 1),
            platform_version,
        )
        .await;
        assert_refused_for_underpaying(join, fund, fund - 1);
        let specialized_balance_id = dpns_name_vote_poll(&dpns_contract, "sapphire")
            .specialized_balance_id()
            .expect("expected the specialized balance id");
        assert_eq!(
            platform
                .drive
                .fetch_prefunded_specialized_balance(
                    specialized_balance_id.to_buffer(),
                    None,
                    platform_version,
                )
                .expect("expected to fetch the contest's fund"),
            None,
            "the refused contender opened no contest"
        );

        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            9,
            "sapphire",
            Some(fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, fund, platform_version);
    }

    /// A contest started before protocol version 14 counts its contenders by walking them, not
    /// from a count tree, and from 14 its fund doubles past 250 contenders like any other
    #[tokio::test]
    async fn should_double_the_fund_of_a_contest_started_before_protocol_version_14() {
        let platform_version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version_13,
        )
        .await;
        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            250,
            platform_version_13,
        );

        let transaction = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform_state,
                &mut PlatformState::clone(&platform_state),
                &BlockInfo::default_with_time(
                    platform_state
                        .last_committed_block_time_ms()
                        .unwrap_or_default()
                        + 1000,
                ),
                &transaction,
                13,
                platform_version,
            )
            .expect("expected the first block of the latest protocol version");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the transaction");
        let mut upgraded_state = platform_state.as_ref().clone();
        // The state runs the version the upgrade went to: from protocol version 15 the
        // upgrade re-stores DPNS v3, which the version 14 create trigger does not read
        upgraded_state.set_current_protocol_version_in_consensus(platform_version.protocol_version);
        upgraded_state.set_next_epoch_protocol_version(platform_version.protocol_version);
        platform.state.store(Arc::new(upgraded_state));
        let platform_state = platform.state.load();

        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);
        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            Some(fund),
            platform_version,
        )
        .await;
        assert_refused_for_underpaying(join, 2 * fund, fund);

        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            Some(2 * fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, 2 * fund, platform_version);
    }

    /// A contest accepts at most `max_contenders_per_contest` contenders (1,000): the one that
    /// would be the 1,001st is refused, paid
    #[tokio::test]
    async fn should_refuse_a_contender_past_the_most_a_contest_accepts() {
        let platform_version = PlatformVersion::latest();
        let max_contenders = platform_version.system_limits.max_contenders_per_contest as u64;
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;

        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            max_contenders - 1,
            platform_version,
        );
        // The 1,000th contender pays 32,768 times the fund
        let fund = required_vote_resolution_fund(&dpns_contract.id(), "domain", platform_version);
        let join = add_contender_to_dpns_name_contest_paying(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            Some(32_768 * fund),
            platform_version,
        )
        .await;
        assert_joined_paying(&platform, join, 32_768 * fund, platform_version);

        add_contender_to_dpns_name_contest(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            Some("The vote poll ContestedDocumentResourceVotePoll { contract_id: GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec, document_type_name: domain, index_name: parentNameAndLabel, index_values: [string dash, string quantum] } already has 1000 contenders, the most a contest accepts"),
            platform_version,
        )
        .await;
    }

    /// PROTOCOL_VERSION_13: a contest accepts any number of contenders
    #[tokio::test]
    async fn should_accept_a_contender_past_the_most_a_contest_accepts_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
        let max_contenders = PlatformVersion::latest()
            .system_limits
            .max_contenders_per_contest as u64;
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (_, _, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;

        fill_contest_with_bare_contenders(
            &platform,
            &dpns_name_vote_poll(&dpns_contract, "quantum"),
            max_contenders,
            platform_version,
        );
        add_contender_to_dpns_name_contest(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            None,
            platform_version,
        )
        .await;
    }

    #[tokio::test]
    async fn test_that_a_contested_document_can_not_be_added_if_we_are_locked() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (contender_1, contender_2, dpns_contract) = create_dpns_identity_name_contest(
            &mut platform,
            &platform_state,
            7,
            "quantum",
            platform_version,
        )
        .await;

        perform_votes_multi(
            &mut platform,
            dpns_contract.as_ref(),
            vec![
                (TowardsIdentity(contender_1.id()), 3),
                (TowardsIdentity(contender_2.id()), 5),
                (ResourceVoteChoice::Abstain, 8),
                (ResourceVoteChoice::Lock, 10),
            ],
            "quantum",
            10,
            None,
            platform_version,
        )
        .await;

        fast_forward_to_block(
            &platform,
            platform_version
                .dpp
                .validation
                .voting
                .allow_other_contenders_time_testing_ms
                / 2,
            900,
            42,
            0,
            false,
        ); // a time when others can join

        let platform_state = platform.state.load();

        let _contender_3 = add_contender_to_dpns_name_contest(
            &mut platform,
            &platform_state,
            4,
            "quantum",
            None, // this should succeed, as we are under the `platform_version.dpp.validation.voting.allow_other_contenders_time_testing_ms`
            platform_version,
        )
        .await;

        let time_after_distribution_limit = platform_version
            .dpp
            .voting_versions
            .default_vote_poll_time_duration_test_network_ms
            + 10_000; // add 10s (3 seconds is used by create_dpns_identity_name_contest)

        fast_forward_to_block(&platform, time_after_distribution_limit, 900, 42, 0, false); // after distribution

        let platform_state = platform.state.load();

        let transaction = platform.drive.grove.start_transaction();

        platform
            .check_for_ended_vote_polls(
                &platform_state,
                &platform_state,
                &BlockInfo {
                    time_ms: time_after_distribution_limit,
                    height: 900,
                    core_height: 42,
                    epoch: Default::default(),
                },
                Some(&transaction),
                platform_version,
            )
            .expect("expected to check for ended vote polls");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let platform_state = platform.state.load();

        // We expect this to fail

        let expected_error_message = format!(
            "Document Contest for vote_poll ContestedDocumentResourceVotePoll {{ contract_id: GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec, document_type_name: domain, index_name: parentNameAndLabel, index_values: [string dash, string quantum] }} is currently already locked V0(ContestedDocumentVotePollStoredInfoV0 {{ finalized_events: [ContestedDocumentVotePollStoredInfoVoteEventV0 {{ resource_vote_choices: [FinalizedResourceVoteChoicesWithVoterInfo {{ resource_vote_choice: TowardsIdentity(BjNejy4r9QAvLHpQ9Yq6yRMgNymeGZ46d48fJxJbMrfW), voters: [2oGomAQc47V9h3mkpyHUPbF74gT2AmoYKg1oSb94Rbwm:1, 4iroeiNBeBYZetCt21kW7FGyczE8WqoqzZ48YAHwyV7R:1, Cdf8V4KGHHd395x5xPJPPrzTKwmp5MqbuszSE2iMzzeP:1] }}, FinalizedResourceVoteChoicesWithVoterInfo {{ resource_vote_choice: TowardsIdentity(FiLk5pGtspYtF65PKsQq3YFr1DEiXPHTZeKjusT6DuqN), voters: [] }}, FinalizedResourceVoteChoicesWithVoterInfo {{ resource_vote_choice: TowardsIdentity(Fv8S6kTbNrRqKC7PR7XcRUoPR59bxNhhggg5mRaNN6ow), voters: [4MK8GWEWX1PturUqjZJefdE4WGrUqz1UQZnbK17ENkeA:1, 5gRudU7b4n8LYkNvhZomv6FtMrP7gvaTvRrHKfaTS22K:1, AfzQBrdwzDuTVdXrMWqQyVvXRWqPMDVjA76hViuGLh6W:1, E75wdFZB22P1uW1wJBJGPgXZuZKLotK7YmbH5wUk5msH:1, G3ZfS2v39x6FuLGnnJ1RNQyy4zn4Wb64KiGAjqj39wUu:1] }}, FinalizedResourceVoteChoicesWithVoterInfo {{ resource_vote_choice: Abstain, voters: [5Ur8tDxJnatfUd9gcVFDde7ptHydujZzJLNTxa6aMYYy:1, 93Gsg14oT9K4FLYmC7N26uS4g5b7JcM1GwGEDeJCCBPJ:1, 96eX4PTjbXRuGHuMzwXdptWFtHcboXbtevk51Jd73pP7:1, AE9xm2mbemDeMxPUzyt35Agq1axRxggVfV4DRLAZp7Qt:1, FbLyu5d7JxEsvSsujj7Wopg57Wrvz9HH3UULCusKpBnF:1, GsubMWb3LH1skUJrcxTmZ7wus1habJcbpb8su8yBVqFY:1, H9UrL7aWaxDmXhqeGMJy7LrGdT2wWb45mc7kQYsoqwuf:1, Hv88mzPZVKq2fnjoUqK56vjzkcmqRHpWE1ME4z1MXDrw:1] }}, FinalizedResourceVoteChoicesWithVoterInfo {{ resource_vote_choice: Lock, voters: [F1oA8iAoyJ8dgCAi2GSPqcNhp9xEuAqhP47yXBDw5QR:1, 2YSjsJUp74MJpm12rdn8wyPR5MY3c322pV8E8siw989u:1, 3fQrmN4PWhthUFnCFTaJqbT2PPGf7MytAyik4eY1DP8V:1, 7r7gnAiZunVLjtSd5ky4yvPpnWTFYbJuQAapg8kDCeNK:1, 86TUE89xNkBDcmshXRD198xjAvMmKecvHbwo6i83AmqA:1, 97iYr4cirPdG176kqa5nvJWT9tsnqxHmENfRnZUgM6SC:1, 99nKfYZL4spsTe9p9pPNhc1JWv9yq4CbPPMPm87a5sgn:1, BYAqFxCVwMKrw5YAQMCFQGiAF2v3YhKRm2EdGfgkYN9G:1, CGKeK3AfdZUxXF3qH9zxp5MR7Z4WvDVqMrU5wjMKqT5C:1, HRPPEX4mdoZAMkg6NLJUgDzN4pSTpiDXEAGcR5JBdiXX:1] }}], start_block: BlockInfo {{ time_ms: 3000, height: 1, core_height: 0, epoch: 0 }}, finalization_block: BlockInfo {{ time_ms: {}, height: 900, core_height: 42, epoch: 0 }}, winner: Locked }}], vote_poll_status: Locked, locked_count: 1 }}), unlocking is possible by paying 400000000000 credits",
            time_after_distribution_limit
        );

        let _contender_4 = add_contender_to_dpns_name_contest(
            &mut platform,
            &platform_state,
            9,
            "quantum",
            Some(expected_error_message.as_str()), // this should fail, as it is locked
            platform_version,
        )
        .await;
    }

    #[tokio::test]
    async fn test_document_creation_on_restricted_document_type_that_only_allows_contract_owner_to_create(
    ) {
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (another_identity, another_identity_signer, another_identity_key) =
            setup_identity(&mut platform, 450, dash_to_credits!(0.1));

        let card_game_path = "tests/supporting_files/contract/crypto-card-game/crypto-card-game-direct-purchase-creation-restricted-to-owner.json";

        let platform_state = platform.state.load();
        let platform_version = platform_state
            .current_platform_version()
            .expect("expected to get current platform version");

        // let's construct the grovedb structure for the card game data contract
        let mut contract = json_document_to_contract(card_game_path, true, platform_version)
            .expect("expected to get data contract");

        contract.set_owner_id(identity.id());

        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply contract successfully");

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        assert_eq!(
            card_document_type.creation_restriction_mode(),
            CreationRestrictionMode::OwnerOnly
        );

        let mut rng = StdRng::seed_from_u64(433);

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // There is no issue because the creator of the contract made the document

        assert_eq!(processing_result.valid_count(), 1);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        // Now let's try for another identity

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                another_identity.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 8.into());
        document.set("defense", 2.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &another_identity_key,
                2,
                0,
                None,
                &another_identity_signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // There is no issue because the creator of the contract made the document

        assert_eq!(processing_result.invalid_paid_count(), 1);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let result = processing_result.into_execution_results().remove(0);

        let PaidConsensusError {
            error: consensus_error,
            ..
        } = result
        else {
            panic!("expected a paid consensus error");
        };
        assert_eq!(consensus_error.to_string(), "Document Creation on 86LHvdC1Tqx5P97LQUSibGFqf2vnKFpB6VkqQ7oso86e:card is not allowed because of the document type's creation restriction mode Owner Only");
    }

    #[tokio::test]
    async fn test_document_creation_on_search_system_contract_fails_due_to_restriction() {
        // Build test platform
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();

        // Create an identity that will attempt to create the document
        let (identity, signer, key) = setup_identity(&mut platform, 999, dash_to_credits!(0.1));

        // Obtain the current platform state and version
        let platform_state = platform.state.load();
        let platform_version = platform_state
            .current_platform_version()
            .expect("expected to get current platform version");

        // Load the system Search contract
        let search_contract = platform
            .drive
            .cache
            .system_data_contracts
            .load_keyword_search(platform_version)
            .expect("expected the keyword_search system contract");

        platform
            .drive
            .apply_contract(
                &search_contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("expected to apply contract successfully");

        // Get the document type from the search contract.
        let doc_type = search_contract
            .document_type_for_name("contractKeywords")
            .expect("expected to find 'contractKeywords' in Search contract");

        // Verify that the document type has the restrictive creation mode
        assert_eq!(
            doc_type.creation_restriction_mode(),
            CreationRestrictionMode::NoCreationAllowed,
            "Expected creation restriction mode to be NoCreationAllowed (2)."
        );

        // Create a random document
        let mut rng = StdRng::seed_from_u64(123456);
        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = doc_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected to create a random document");
        document
            .set_id_for_creation(doc_type, &entropy.0, 1, platform_version)
            .expect("expected to set the document id");

        // Set fields in the document
        document.set("keyword", "meme".into());
        document.set("contractId", Identifier::random().into());

        // Create the transition
        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                doc_type,
                entropy.0,
                &key,
                1,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        // Start transaction and submit the transition
        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // Since the creationRestrictionMode is 2 (NoCreationAllowed), this should fail
        assert_eq!(
            processing_result.invalid_paid_count(),
            1,
            "Expected exactly 1 invalid paid transition"
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        // Check the returned consensus error
        let result = processing_result.into_execution_results().remove(0);
        let PaidConsensusError {
            error: consensus_error,
            ..
        } = result
        else {
            panic!("expected a paid consensus error");
        };

        // Compare message to whatever your code sets for this error
        assert_eq!(
            consensus_error.to_string(),
            format!(
                "Document Creation on {}:{} is not allowed because of the document type's creation restriction mode No Creation Allowed",
                search_contract.id().to_string(Encoding::Base58),
                "contractKeywords"
            ),
            "Mismatch in error message"
        );
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_burn() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_burn_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id, buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(10),
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
            .validate_token_aggregated_balance(&transaction, platform_version)
            .expect("expected to validate token aggregated balances");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He had 15, but spent 10
        assert_eq!(token_balance, Some(5));

        // There was a burn so the contract owner shouldn't have gotten more tokens
        let contract_owner_token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                contract_owner_id.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He started with None, so should have None
        assert_eq!(contract_owner_token_balance, None);
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_transfer() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_transfer_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id, buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(10),
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
            .validate_token_aggregated_balance(&transaction, platform_version)
            .expect("expected to validate token aggregated balances");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // The buyer had 15, but spent 10
        assert_eq!(token_balance, Some(5));

        let contract_owner_token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                contract_owner_id.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He was paid 10
        assert_eq!(contract_owner_token_balance, Some(10));
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_transfer_to_ones_self() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, signer, key) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_transfer_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id, contract_owner_id.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                contract_owner_id.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(10),
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
            .validate_token_aggregated_balance(&transaction, platform_version)
            .expect("expected to validate token aggregated balances");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                contract_owner_id.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He still has 15
        assert_eq!(token_balance, Some(15));
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_not_spending_enough() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_burn_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id.into(), buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(9),
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
                    StateError::IdentityHasNotAgreedToPayRequiredTokenAmountError(_)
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

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He should still have 15
        assert_eq!(token_balance, Some(15));
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_minimum_cost_set_rare_scenario() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_burn_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id.into(), buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: Some(12),
                    maximum_token_cost: None,
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
                    StateError::IdentityHasNotAgreedToPayRequiredTokenAmountError(_)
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

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He should still have 15
        assert_eq!(token_balance, Some(15));
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_agreeing_to_too_much() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_burn_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id.into(), buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None,
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(12),
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He had 15, but only spent 10
        assert_eq!(token_balance, Some(5));
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_a_token_token_info_not_set() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_burn_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        add_tokens_to_identity(&mut platform, gold_token_id.into(), buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(15));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
                error: ConsensusError::StateError(StateError::RequiredTokenPaymentInfoNotSetError(
                    _
                )),
                ..
            }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // Nothing should have happened
        assert_eq!(token_balance, Some(15));
    }

    #[tokio::test]
    async fn test_document_creation_not_enough_token_balance_to_create_document() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (contract_owner_id, _, _) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (contract, gold_token_id, _) =
            create_card_game_internal_token_contract_with_owner_identity_burn_tokens(
                &mut platform,
                contract_owner_id.id(),
                platform_version,
            );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(0));

        assert_eq!(contract.tokens().len(), 2);

        // We need 10 tokens, we have 8.
        add_tokens_to_identity(&mut platform, gold_token_id, buyer.id(), 8);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(gold_token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(8));

        let card_document_type = contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: None, // This contract
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: None, // We'll pay whatever
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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
                    StateError::IdentityDoesNotHaveEnoughTokenBalanceError(_)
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

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                gold_token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // We should still have 8
        assert_eq!(token_balance, Some(8));
    }

    #[tokio::test]
    async fn test_document_creation_paid_with_an_external_token() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (document_contract_owner_id, _, _) =
            setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let (token_contract_owner_id, _, _) =
            setup_identity(&mut platform, 11, dash_to_credits!(0.1));

        let (buyer, signer, key) = setup_identity(&mut platform, 234, dash_to_credits!(0.1));

        let (token_contract, token_id) = create_token_contract_with_owner_identity(
            &mut platform,
            token_contract_owner_id.id(),
            None::<fn(&mut TokenConfiguration)>,
            None,
            None,
            None,
            platform_version,
        );

        let document_contract = create_card_game_external_token_contract_with_owner_identity(
            &mut platform,
            token_contract.id(),
            0,
            5,
            GasFeesPaidBy::DocumentOwner,
            document_contract_owner_id.id(),
            platform_version,
        );

        let token_supply = platform
            .drive
            .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(100000));

        assert_eq!(token_contract.tokens().len(), 1);

        add_tokens_to_identity(&mut platform, token_id.into(), buyer.id(), 15);

        let token_supply = platform
            .drive
            .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(100015));

        let card_document_type = document_contract
            .document_type_for_name("card")
            .expect("expected a profile document type");

        assert_eq!(
            card_document_type.document_creation_token_cost(),
            Some(DocumentActionTokenCost {
                contract_id: Some(token_contract.id()),
                token_contract_position: 0,
                token_amount: 5,
                effect: Default::default(),
                gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                optional: false,
            })
        );

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = card_document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                buyer.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(card_document_type, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("attack", 4.into());
        document.set("defense", 7.into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
                card_document_type,
                entropy.0,
                &key,
                2,
                0,
                Some(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
                    payment_token_contract_id: Some(token_contract.id()),
                    token_contract_position: 0,
                    minimum_token_cost: None,
                    maximum_token_cost: Some(5),
                    gas_fees_paid_by: GasFeesPaidBy::DocumentOwner,
                })),
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        assert_matches!(
            documents_batch_create_transition,
            StateTransition::Batch(BatchTransition::V1(_))
        );

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![documents_batch_create_serialized_transition.clone()],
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

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                token_id.to_buffer(),
                buyer.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He had 15, but spent 5
        assert_eq!(token_balance, Some(10));

        let token_supply = platform
            .drive
            .fetch_token_total_supply(token_id.to_buffer(), None, platform_version)
            .expect("expected to fetch total supply");

        assert_eq!(token_supply, Some(100015));

        let token_balance = platform
            .drive
            .fetch_identity_token_balance(
                token_id.to_buffer(),
                document_contract_owner_id.id().to_buffer(),
                None,
                platform_version,
            )
            .expect("expected to fetch token balance");

        // He was paid 5
        assert_eq!(token_balance, Some(5));
    }

    const REFERENCE_VALIDATION_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract.json";
    const REFERENCE_VALIDATION_NESTED_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-nested.json";
    const REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-contract-ref.json";
    /// The `id` of the contract-reference fixture contract; the happy-path test
    /// references it since it is the one contract known to exist in state.
    const REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_ID: &str =
        "4Bqs6itzfoDXzmgQibYZQABbqYsXmawVf7SKe3mKDQVd";
    const REFERENCE_VALIDATION_ELECTED_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-elected-contract-ref.json";
    /// The `id` of the elected-contract-reference fixture: the one contract in state in its
    /// tests, and one that declares no moderation, so a reference to it is unmet.
    const REFERENCE_VALIDATION_ELECTED_CONTRACT_REF_CONTRACT_ID: &str =
        "9k3RE6kHNTsDmyXFwEPpiFQ3ipXfp5FuXGXpQ1rDHDJb";
    const REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-election-open-contract-ref.json";
    /// The `id` of the election-open-contract-reference fixture: in state in its tests, and
    /// one that declares no moderation, so a reference to it is unmet.
    const REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_ID: &str =
        "FutvNUuQYthkyfNtaEsdJEFsnCQshBohD9GP7NrSUwR";
    const REFERENCE_VALIDATION_AGED_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-aged-contract-ref.json";
    /// The `id` of the aged-contract-reference fixture (`minimumAgeSeconds: 3600`): written to
    /// state without a creation time, so a reference to it is unmet.
    const REFERENCE_VALIDATION_AGED_CONTRACT_REF_CONTRACT_ID: &str =
        "GbYWKJSr6P7fJqkAdSCNM5kuN2eBewAgYfrMJ22rfhrD";
    const REFERENCE_VALIDATION_UPDATED_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-updated-contract-ref.json";
    /// The block time the aged- and updated-contract-reference tests write the referring
    /// document at
    const AGED_REFERENCE_BLOCK_TIME_MS: u64 = 1_700_000_000_000;
    /// The minimum age, and minimum time since the last update, the aged- and
    /// updated-contract-reference fixtures declare, in milliseconds
    const AGED_REFERENCE_MINIMUM_AGE_MS: u64 = 3_600_000;
    const REFERENCE_VALIDATION_OWNER_SELF_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-self-contract-ref.json";
    /// The `id` of the self-owned-contract-reference fixture (`owner: "self"`): owned by an
    /// identity that is not the writer, so a reference to it is unmet.
    const REFERENCE_VALIDATION_OWNER_SELF_CONTRACT_REF_CONTRACT_ID: &str =
        "Gb9ZqQQTAoV7JCUrZhsS4ssZozbE33Suunzhr7RVy2pD";
    const REFERENCE_VALIDATION_OWNER_OTHER_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-other-contract-ref.json";
    /// The `id` of the other-owned-contract-reference fixture (`owner: "other"`): owned by an
    /// identity that is not the writer, so a reference to it is met.
    const REFERENCE_VALIDATION_OWNER_OTHER_CONTRACT_REF_CONTRACT_ID: &str =
        "EPHoATa8ifeWoviLaxTQRWfsJUHAQUCro6dEkwgjwog7";
    const REFERENCE_VALIDATION_READONLY_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-readonly-contract-ref.json";
    /// The `id` of the read-only-contract-reference fixture (`readonly: true`): not read-only
    /// itself, so a reference to it is unmet.
    const REFERENCE_VALIDATION_READONLY_CONTRACT_REF_CONTRACT_ID: &str =
        "2FkduiNwoBct7PdxmCRYgLxckj4s8dhx7tXLUUpq74Qk";
    const REFERENCE_VALIDATION_KEEPS_HISTORY_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-keeps-history-contract-ref.json";
    /// The `id` of the history-keeping-contract-reference fixture (`keepsHistory: true`): not
    /// keeping history itself, so a reference to it is unmet.
    const REFERENCE_VALIDATION_KEEPS_HISTORY_CONTRACT_REF_CONTRACT_ID: &str =
        "7gQQ8BdF9gem9YxBNLd3QW7AmiGYNTTuVLerkiJZ3JCx";
    const REFERENCE_VALIDATION_OWNER_PROTECTED_CONTRACT_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-protected-contract-ref.json";
    /// The `id` of the owner-protected-contract-reference fixture (`ownerProtected: true`):
    /// declaring no moderation at all, so a reference to it is unmet.
    const REFERENCE_VALIDATION_OWNER_PROTECTED_CONTRACT_REF_CONTRACT_ID: &str =
        "6BL67iVAJ5eiVne4qXJGNRGpVqB2b2TKiF1odQ7y2qjn";
    const REFERENCE_VALIDATION_TOKEN_REF_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-token-ref.json";
    const REFERENCE_VALIDATION_OPTIONAL_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-optional.json";

    /// References the mutator can point document fields at: the two identities
    /// existing in state and the id of a token that exists in state.
    struct ReferenceTargets {
        identity_id: Identifier,
        other_identity_id: Identifier,
        token_id: Identifier,
    }

    // Helper to run document creation with custom reference mutations.
    async fn run_reference_validation_creation_with_mutator<F>(
        contract_path: &str,
        mutator: F,
    ) -> StateTransitionExecutionResult
    where
        F: FnOnce(&mut Document, &ReferenceTargets),
    {
        run_reference_validation_creation_with_setup_and_mutator(
            contract_path,
            BlockInfo::default(),
            |_, _, _| Identifier::default(),
            |document, targets, _| mutator(document, targets),
        )
        .await
    }

    /// Like `run_reference_validation_creation_with_mutator`, with a `setup` step that writes
    /// whatever else the test needs into state before the contract, given the targets already
    /// in state (the writer's identity among them), and hands the mutator an id it produced
    /// (a contract's, say). The document is written in a block of `block_info`.
    async fn run_reference_validation_creation_with_setup_and_mutator<S, F>(
        contract_path: &str,
        block_info: BlockInfo,
        setup: S,
        mutator: F,
    ) -> StateTransitionExecutionResult
    where
        S: FnOnce(
            &mut TempPlatform<MockCoreRPCLike>,
            &ReferenceTargets,
            &PlatformVersion,
        ) -> Identifier,
        F: FnOnce(&mut Document, &ReferenceTargets, Identifier),
    {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));
        let (other_identity, ..) = setup_identity(&mut platform, 959, dash_to_credits!(0.1));

        let (_token_contract, token_id) = create_token_contract_with_owner_identity(
            &mut platform,
            other_identity.id(),
            None::<fn(&mut TokenConfiguration)>,
            None,
            None,
            None,
            platform_version,
        );

        let targets = ReferenceTargets {
            identity_id: identity.id(),
            other_identity_id: other_identity.id(),
            token_id,
        };

        let setup_id = setup(&mut platform, &targets, platform_version);

        let contract = setup_contract(
            &platform.drive,
            contract_path,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let message = contract
            .document_type_for_name("message")
            .expect("expected a message document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = message
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(message, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        mutator(&mut document, &targets, setup_id);

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                message,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[documents_batch_create_serialized_transition],
                &platform_state,
                &block_info,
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
            .expect("expected to commit transaction");

        processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone()
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_identity_missing() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_CONTRACT_PATH,
            |document, _| {
                document.set("toUserId", Identifier::random().into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_identity_exists() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_CONTRACT_PATH,
            |document, targets| {
                document.set("toUserId", targets.identity_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_contract_missing() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", Identifier::random().into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_optional_reference_not_set() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_OPTIONAL_CONTRACT_PATH,
            |document, _| {
                document.remove("optionalUserId");
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_optional_reference_set_to_missing_identity() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_OPTIONAL_CONTRACT_PATH,
            |document, _| {
                document.set("optionalUserId", Identifier::random().into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_token_missing() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_TOKEN_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refTokenId", Identifier::random().into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_token_exists() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_TOKEN_REF_CONTRACT_PATH,
            |document, targets| {
                document.set("refTokenId", targets.token_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_contract_exists() {
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A contract with an elected moderation team, protecting its owner from the team or not,
    /// for a reference that requires one. It is written to state directly, the way the
    /// fixtures are, so the moderated type needs no list behind it.
    fn insert_elected_contract(
        owner_protected: bool,
    ) -> impl FnOnce(&mut TempPlatform<MockCoreRPCLike>, &ReferenceTargets, &PlatformVersion) -> Identifier
    {
        insert_elected_contract_with(None, None, owner_protected)
    }

    /// An elected contract with the given election delay, recorded creation time and owner
    /// protection, written to state directly, the way the fixtures are.
    fn insert_elected_contract_with(
        election_delay: Option<u32>,
        created_at: Option<u64>,
        owner_protected: bool,
    ) -> impl FnOnce(&mut TempPlatform<MockCoreRPCLike>, &ReferenceTargets, &PlatformVersion) -> Identifier
    {
        move |platform, _targets, _platform_version| {
            use dpp::data_contract::accessors::v0::DataContractV0Getters;
            use dpp::data_contract::accessors::v1::DataContractV1Setters;
            use dpp::data_contract::config::moderation::{
                ContractModerationConfig, ContractModerators, ElectedModerators, InterimModerators,
                ModerationAbility, DEFAULT_ELECTION_WINDOW_SECONDS,
            };
            use std::collections::{BTreeMap, BTreeSet};

            let contract = setup_contract(
                &platform.drive,
                REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH,
                Some([0xE1; 32]),
                None,
                Some(|contract: &mut DataContract| {
                    contract.set_created_at(created_at);
                    contract.set_config(contract.config().clone().with_moderation(Some(
                        ContractModerationConfig {
                            banlist: true,
                            suspensions: true,
                            warnings: false,
                            moderators: ContractModerators::Elected(Box::new(ElectedModerators {
                                join_window: DEFAULT_ELECTION_WINDOW_SECONDS,
                                vote_window: DEFAULT_ELECTION_WINDOW_SECONDS,
                                challenge_cool_down: Some(1_209_600),
                                election_delay,
                                max_added_moderators: 0,
                                moderated_document_types: BTreeMap::from([(
                                    "message".to_string(),
                                    BTreeSet::from([ModerationAbility::Ban]),
                                )]),
                                interim: InterimModerators::ContractOwner,
                                owner_protected,
                            })),
                        },
                    )));
                }),
                None,
                None,
            );
            contract.id()
        }
    }

    /// A contract with the id `contract_id` whose config `configure` adjusts, for a reference
    /// that requires something of the config. Written to state directly, the way the fixtures
    /// are.
    fn insert_contract_configured(
        contract_id: [u8; 32],
        configure: impl FnOnce(&mut DataContractConfig),
    ) -> impl FnOnce(&mut TempPlatform<MockCoreRPCLike>, &ReferenceTargets, &PlatformVersion) -> Identifier
    {
        move |platform, _targets, _platform_version| {
            use dpp::data_contract::accessors::v0::DataContractV0Getters;

            let contract = setup_contract(
                &platform.drive,
                REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH,
                Some(contract_id),
                None,
                Some(|contract: &mut DataContract| {
                    let mut config = contract.config().clone();
                    configure(&mut config);
                    contract.set_config(config);
                }),
                None,
                None,
            );
            contract.id()
        }
    }
    #[tokio::test]
    async fn should_document_creation_fail_when_election_open_contract_is_not_elected() {
        // The fixture contract itself exists in state and declares no moderation at all
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "moderation"
                && e.required() == "electionOpen"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_elected_contract_declares_no_election_delay() {
        // No delay: the election is open from the contract's creation, whether or not the
        // creation time is recorded
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_elected_contract_with(None, None, false),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_the_election_delay_has_not_passed() {
        // Created one millisecond less than its own delay before the block
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_elected_contract_with(
                Some(3600),
                Some(AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS + 1),
                false,
            ),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &Identifier::from([0xE1; 32])
                && e.field() == "moderation"
                && e.required() == "electionOpen"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_a_delayed_contract_has_no_creation_time() {
        // A delay on a contract of unknown age never opens
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_elected_contract_with(Some(1), None, false),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.field() == "moderation" && e.required() == "electionOpen"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_the_election_delay_has_passed() {
        // Created exactly its own delay before the block
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_ELECTION_OPEN_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_elected_contract_with(
                Some(3600),
                Some(AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS),
                false,
            ),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_contract_is_not_elected_moderated() {
        // The fixture contract itself exists in state and declares no moderation at all
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_ELECTED_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_ELECTED_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "moderation"
                && e.required() == "elected"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_elected_contract_missing() {
        // A missing contract is still reported as missing, not as unmet
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_ELECTED_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", Identifier::random().into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_contract_is_elected_moderated() {
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_ELECTED_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_elected_contract(false),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A contract created at `created_at`, for a reference that requires a minimum age. It is
    /// written to state directly, the way the fixtures are, with the creation time a contract
    /// create transition would have recorded.
    fn insert_contract_created_at(
        created_at: Option<u64>,
    ) -> impl FnOnce(&mut TempPlatform<MockCoreRPCLike>, &ReferenceTargets, &PlatformVersion) -> Identifier
    {
        insert_contract_with_times(created_at, None)
    }

    /// A contract created at `created_at` and last updated at `updated_at`, the times the
    /// create and update transitions would have recorded, written to state directly.
    fn insert_contract_with_times(
        created_at: Option<u64>,
        updated_at: Option<u64>,
    ) -> impl FnOnce(&mut TempPlatform<MockCoreRPCLike>, &ReferenceTargets, &PlatformVersion) -> Identifier
    {
        move |platform, _targets, _platform_version| {
            use dpp::data_contract::accessors::v1::DataContractV1Setters;

            let contract = setup_contract(
                &platform.drive,
                REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH,
                Some([0xA6; 32]),
                None,
                Some(|contract: &mut DataContract| {
                    contract.set_created_at(created_at);
                    contract.set_updated_at(updated_at);
                }),
                None,
                None,
            );
            contract.id()
        }
    }

    fn aged_reference_block_info() -> BlockInfo {
        BlockInfo {
            time_ms: AGED_REFERENCE_BLOCK_TIME_MS,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_contract_is_too_young() {
        // Created one millisecond less than the minimum age before the block
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_AGED_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_contract_created_at(Some(
                AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS + 1,
            )),
            |document, _, young_contract_id| {
                document.set("refContractId", young_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &Identifier::from([0xA6; 32])
                && e.field() == "minimumAgeSeconds"
                && e.required() == "3600"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_contract_has_no_creation_time() {
        // The fixture contract itself exists in state, written without a creation time, as a
        // contract created before contracts recorded one would be: its age is unknown
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_AGED_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_AGED_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            |_, _, _| Identifier::default(),
            |document, _, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "minimumAgeSeconds"
                && e.required() == "3600"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_contract_was_updated_too_recently() {
        // Created long before the block, but updated one millisecond less than the minimum
        // before it: the update restarts the clock
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_UPDATED_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_contract_with_times(
                Some(AGED_REFERENCE_BLOCK_TIME_MS - 100 * AGED_REFERENCE_MINIMUM_AGE_MS),
                Some(AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS + 1),
            ),
            |document, _, updated_contract_id| {
                document.set("refContractId", updated_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &Identifier::from([0xA6; 32])
                && e.field() == "minimumSecondsSinceUpdate"
                && e.required() == "3600"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_contract_was_updated_long_enough_ago()
    {
        // Updated exactly the minimum before the block
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_UPDATED_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_contract_with_times(
                Some(AGED_REFERENCE_BLOCK_TIME_MS - 100 * AGED_REFERENCE_MINIMUM_AGE_MS),
                Some(AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS),
            ),
            |document, _, updated_contract_id| {
                document.set("refContractId", updated_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_never_updated_referenced_contract_is_old_enough()
    {
        // Never updated: the creation time is the last change
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_UPDATED_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_contract_created_at(Some(
                AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS,
            )),
            |document, _, old_contract_id| {
                document.set("refContractId", old_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_contract_is_old_enough() {
        // Created exactly the minimum age before the block
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_AGED_CONTRACT_REF_CONTRACT_PATH,
            aged_reference_block_info(),
            insert_contract_created_at(Some(
                AGED_REFERENCE_BLOCK_TIME_MS - AGED_REFERENCE_MINIMUM_AGE_MS,
            )),
            |document, _, old_contract_id| {
                document.set("refContractId", old_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A contract owned by the writer of the referring document, for a reference that requires
    /// the referenced contract to be, or not to be, the writer's own. Written to state directly,
    /// the way the fixtures are.
    fn insert_contract_owned_by_writer(
        platform: &mut TempPlatform<MockCoreRPCLike>,
        targets: &ReferenceTargets,
        _platform_version: &PlatformVersion,
    ) -> Identifier {
        let contract = setup_contract(
            &platform.drive,
            REFERENCE_VALIDATION_CONTRACT_REF_CONTRACT_PATH,
            Some([0xB1; 32]),
            Some(targets.identity_id.to_buffer()),
            None::<fn(&mut DataContract)>,
            None,
            None,
        );
        contract.id()
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_required_self_owned_contract_is_the_writers() {
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_OWNER_SELF_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_contract_owned_by_writer,
            |document, _, own_contract_id| {
                document.set("refContractId", own_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_self_owned_contract_is_someone_elses() {
        // The fixture contract itself exists in state, owned by an identity that is not the
        // writer
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_OWNER_SELF_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_OWNER_SELF_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "owner"
                && e.required() == "self"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_required_other_owned_contract_is_someone_elses()
    {
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_OWNER_OTHER_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_OWNER_OTHER_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_other_owned_contract_is_the_writers() {
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_OWNER_OTHER_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_contract_owned_by_writer,
            |document, _, own_contract_id| {
                document.set("refContractId", own_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &Identifier::from([0xB1; 32])
                && e.field() == "owner"
                && e.required() == "other"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_required_readonly_contract_is_readonly() {
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_READONLY_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_contract_configured([0xC1; 32], |config| config.set_readonly(true)),
            |document, _, readonly_contract_id| {
                document.set("refContractId", readonly_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_readonly_contract_is_updatable() {
        // The fixture contract itself exists in state and is not read-only
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_READONLY_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_READONLY_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "readonly"
                && e.required() == "true"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_required_history_keeping_contract_keeps_history()
    {
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_KEEPS_HISTORY_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_contract_configured([0xC2; 32], |config| config.set_keeps_history(true)),
            |document, _, history_contract_id| {
                document.set("refContractId", history_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_history_keeping_contract_keeps_none() {
        // The fixture contract itself exists in state and keeps no history
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_KEEPS_HISTORY_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_KEEPS_HISTORY_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "keepsHistory"
                && e.required() == "true"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_required_owner_protection_is_declared() {
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_OWNER_PROTECTED_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_elected_contract(true),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_owner_protection_is_not_declared() {
        // Elected moderation whose declaration leaves the owner unprotected
        let result = run_reference_validation_creation_with_setup_and_mutator(
            REFERENCE_VALIDATION_OWNER_PROTECTED_CONTRACT_REF_CONTRACT_PATH,
            BlockInfo::default(),
            insert_elected_contract(false),
            |document, _, elected_contract_id| {
                document.set("refContractId", elected_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &Identifier::from([0xE1; 32])
                && e.field() == "ownerProtected"
                && e.required() == "true"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_required_owner_protection_has_no_elected_moderation(
    ) {
        // The fixture contract itself exists in state and declares no moderation at all, so
        // there is no owner protection flag to meet either value
        let existing_contract_id = Identifier::from_string(
            REFERENCE_VALIDATION_OWNER_PROTECTED_CONTRACT_REF_CONTRACT_ID,
            Encoding::Base58,
        )
        .expect("expected a valid contract id");

        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_OWNER_PROTECTED_CONTRACT_REF_CONTRACT_PATH,
            |document, _| {
                document.set("refContractId", existing_contract_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedContractRequirementNotMetError(ref e)),
                ..
            } if e.contract_id() == &existing_contract_id
                && e.field() == "ownerProtected"
                && e.required() == "true"
                && e.path() == "refContractId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_with_nested_and_multiple_references() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_NESTED_CONTRACT_PATH,
            |document, targets| {
                document.set("toUserId", targets.identity_id.into());
                document.set("otherUserId", targets.other_identity_id.into());
                document.set("meta.nestedUserId", targets.identity_id.into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_nested_reference_missing() {
        let result = run_reference_validation_creation_with_mutator(
            REFERENCE_VALIDATION_NESTED_CONTRACT_PATH,
            |document, targets| {
                document.set("toUserId", targets.identity_id.into());
                document.set("otherUserId", targets.other_identity_id.into());
                document.set("meta.nestedUserId", Identifier::random().into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    const REFERENCE_VALIDATION_PERMANENT_DOC_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc.json";
    const REFERENCE_VALIDATION_PERMANENT_DOC_FOREIGN_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-permanent-doc-foreign.json";

    /// Committed documents the permanent-document reference tests can point at:
    /// a `note` in the declaring contract and a `note` in the foreign fixture
    /// contract (both types have `canBeDeleted: false`).
    struct PermanentReferenceTargets {
        note_id: Identifier,
        foreign_note_id: Identifier,
    }

    /// Registers the permanent-document fixture contract and its foreign
    /// counterpart, creates and commits a `note` document in each, then creates
    /// a `message` document mutated by the test and returns that transition's
    /// execution result.
    async fn run_permanent_document_reference_creation<F>(
        mutator: F,
    ) -> StateTransitionExecutionResult
    where
        F: FnOnce(&mut Document, &PermanentReferenceTargets),
    {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let contract = setup_contract(
            &platform.drive,
            REFERENCE_VALIDATION_PERMANENT_DOC_CONTRACT_PATH,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let foreign_contract = setup_contract(
            &platform.drive,
            REFERENCE_VALIDATION_PERMANENT_DOC_FOREIGN_CONTRACT_PATH,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let mut note_ids = Vec::new();

        for (note_contract, nonce) in [(&contract, 2), (&foreign_contract, 3)] {
            let note = note_contract
                .document_type_for_name("note")
                .expect("expected a note document type");

            let note_entropy = Bytes32::random_with_rng(&mut rng);

            let mut note_document = note
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    identity.id(),
                    note_entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random note document");
            note_document
                .set_id_for_creation(note, &note_entropy.0, nonce, platform_version)
                .expect("expected to set the document id");

            note_ids.push(note_document.id());

            let note_create_transition =
                BatchTransition::new_document_creation_transition_from_document(
                    note_document,
                    note,
                    note_entropy.0,
                    &key,
                    nonce,
                    0,
                    None,
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expect to create note batch transition");

            let note_create_serialized_transition = note_create_transition
                .serialize_to_bytes()
                .expect("expected note batch serialized state transition");

            let transaction = platform.drive.grove.start_transaction();

            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[note_create_serialized_transition],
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

        let targets = PermanentReferenceTargets {
            note_id: note_ids[0],
            foreign_note_id: note_ids[1],
        };

        let message = contract
            .document_type_for_name("message")
            .expect("expected a message document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = message
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                // The reference properties are all optional; each test sets
                // only the one it exercises
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random message document");
        document
            .set_id_for_creation(message, &entropy.0, 4, platform_version)
            .expect("expected to set the document id");

        mutator(&mut document, &targets);

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                message,
                entropy.0,
                &key,
                4,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[documents_batch_create_serialized_transition],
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
            .expect("expected to commit transaction");

        processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone()
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_permanent_document_exists() {
        let result = run_permanent_document_reference_creation(|document, targets| {
            document.set("noteId", targets.note_id.into());
        })
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_permanent_document_in_other_contract()
    {
        // Exercises the foreign-contract path: the referenced contract is
        // fetched from state (billed), its document type resolved, and the
        // referenced document's existence checked in that contract's tree
        let result = run_permanent_document_reference_creation(|document, targets| {
            document.set("crossContractNoteId", targets.foreign_note_id.into());
        })
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_permanent_document_missing() {
        let result = run_permanent_document_reference_creation(|document, _| {
            document.set("noteId", Identifier::random().into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_document_type_is_deletable() {
        // The referenced document type exists but allows deletion, so even an
        // existing document of that type may not be referenced
        let result = run_permanent_document_reference_creation(|document, targets| {
            document.set("deletableNoteId", targets.note_id.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedDocumentTypeDeletableError(_)
                ),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_document_type_missing() {
        let result = run_permanent_document_reference_creation(|document, targets| {
            document.set("unknownTypeNoteId", targets.note_id.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedDocumentTypeNotFoundError(
                    _
                )),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_document_contract_missing() {
        let result = run_permanent_document_reference_creation(|document, targets| {
            document.set("foreignNoteId", targets.note_id.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedDocumentTypeNotFoundError(
                    _
                )),
                ..
            }
        );
    }

    const REFERENCE_VALIDATION_IDENTITY_KEY_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-key.json";

    /// Committed state the identity-key reference tests can point at: the test
    /// identity (which has an enabled critical authentication key and a master
    /// key that the helper disables in state).
    struct IdentityKeyReferenceTargets {
        identity_id: Identifier,
        enabled_key_id: KeyID,
        disabled_key_id: KeyID,
        prepared_target: Option<(Identifier, KeyID)>,
    }

    /// Registers the identity-key fixture contract, disables the test
    /// identity's master key in state, then creates a `message` document
    /// mutated by the test and returns the execution result.
    async fn run_identity_key_reference_creation<F>(mutator: F) -> StateTransitionExecutionResult
    where
        F: FnOnce(&mut Document, &IdentityKeyReferenceTargets),
    {
        run_identity_key_reference_creation_at(PlatformVersion::latest(), |_, _| None, mutator)
            .await
    }

    async fn run_identity_key_reference_creation_at<P, F>(
        platform_version: &PlatformVersion,
        prepare: P,
        mutator: F,
    ) -> StateTransitionExecutionResult
    where
        P: FnOnce(
            &mut TempPlatform<MockCoreRPCLike>,
            &PlatformVersion,
        ) -> Option<(Identifier, KeyID)>,
        F: FnOnce(&mut Document, &IdentityKeyReferenceTargets),
    {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let prepared_target = prepare(&mut platform, platform_version);

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        // Key 0 is the master key; documents are signed with the critical key,
        // so disabling it leaves the transition below valid
        platform
            .drive
            .disable_identity_keys(
                identity.id().to_buffer(),
                vec![0],
                1,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to disable the master key");

        let targets = IdentityKeyReferenceTargets {
            identity_id: identity.id(),
            enabled_key_id: key.id(),
            disabled_key_id: 0,
            prepared_target,
        };

        let contract = setup_contract(
            &platform.drive,
            REFERENCE_VALIDATION_IDENTITY_KEY_CONTRACT_PATH,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            Some(platform_version),
        );

        let message = contract
            .document_type_for_name("message")
            .expect("expected a message document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = message
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                // The reference properties are optional; each test sets only
                // what it exercises
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random message document");
        document
            .set_id_for_creation(message, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        mutator(&mut document, &targets);

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                message,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[documents_batch_create_serialized_transition],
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
            .expect("expected to commit transaction");

        processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone()
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_identity_key_exists() {
        let result = run_identity_key_reference_creation(|document, targets| {
            document.set("toUserId", targets.identity_id.into());
            document.set("toKeyIndex", (targets.enabled_key_id as i64).into());
        })
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_identity_key_missing() {
        let result = run_identity_key_reference_creation(|document, targets| {
            document.set("toUserId", targets.identity_id.into());
            document.set("toKeyIndex", 99i64.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    _
                )),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_key_referenced_identity_missing() {
        let result = run_identity_key_reference_creation(|document, _| {
            document.set("toUserId", Identifier::random().into());
            document.set("toKeyIndex", 0i64.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    _
                )),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_identity_key_is_disabled() {
        let result = run_identity_key_reference_creation(|document, targets| {
            document.set("toUserId", targets.identity_id.into());
            document.set("toKeyIndex", (targets.disabled_key_id as i64).into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyDisabledError(
                    _
                )),
                ..
            }
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_it_references_the_key_of_an_operator_the_masternode_returned_to(
    ) {
        let previous = PlatformVersion::get(15).unwrap();
        let latest = PlatformVersion::latest();
        for (version, returns, succeeds) in [
            (previous, false, false),
            (latest, false, false),
            (previous, true, false),
            (latest, true, true),
        ] {
            let result = run_identity_key_reference_creation_at(
                version,
                |platform, version| {
                    let mn = masternode(1, 0x61, None);
                    let operator = Identifier::create_operator_identifier(
                        &mn.pro_tx_hash.into(),
                        &mn.state.pub_key_operator,
                    );
                    let mut initial = operator_key_changes(&[]);
                    initial.added_mns.push(mn);
                    let mut history = vec![initial, operator_key_changes(&[(1, 0x62)])];
                    if returns {
                        history.push(operator_key_changes(&[(1, 0x61)]));
                    }
                    let heights = 1000..=999 + history.len() as u32;
                    for diff in history {
                        platform
                            .core_rpc
                            .expect_get_protx_diff_with_masternodes()
                            .once()
                            .return_once(move |_, _| Ok(diff));
                    }
                    let state = replay_masternode_history(platform, heights, version);
                    platform.state.store(Arc::new(state));
                    Some((operator, 0))
                },
                |document, targets| {
                    let (id, key) = targets.prepared_target.unwrap();
                    document.set("toUserId", id.into());
                    document.set("toKeyIndex", i64::from(key).into());
                },
            )
            .await;
            if succeeds {
                assert_matches!(result, SuccessfulExecution { .. });
            } else {
                assert_matches!(
                    result,
                    PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::ReferencedIdentityKeyDisabledError(_)
                        ),
                        ..
                    }
                );
            }
        }
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_key_id_property_not_set() {
        let result = run_identity_key_reference_creation(|document, targets| {
            document.set("toUserId", targets.identity_id.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedKeyIdPropertyInvalidError(
                    _
                )),
                ..
            }
        );
    }

    /// Registers the key-requirements fixture contract, adds the keys of
    /// [`IdentityKeyRequirementTargets`] to the test identity, then creates a `message`
    /// document mutated by the test and returns the execution result.
    async fn run_identity_key_requirement_creation<F>(mutator: F) -> StateTransitionExecutionResult
    where
        F: FnOnce(&mut Document, &IdentityKeyRequirementTargets),
    {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(433);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let contract = setup_contract(
            &platform.drive,
            REFERENCE_VALIDATION_IDENTITY_KEY_REQUIREMENTS_CONTRACT_PATH,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let targets = add_identity_key_requirement_targets(
            &mut platform,
            &identity,
            key.id(),
            contract.id(),
            platform_version,
        );

        let message = contract
            .document_type_for_name("message")
            .expect("expected a message document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = message
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random message document");
        document
            .set_id_for_creation(message, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        mutator(&mut document, &targets);

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                message,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[documents_batch_create_serialized_transition],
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
            .expect("expected to commit transaction");

        processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone()
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_referenced_key_meets_its_requirements() {
        let result = run_identity_key_requirement_creation(|document, targets| {
            document.set("recipientId", targets.identity_id.into());
            document.set(
                "recipientKeyId",
                (targets.decryption_key_bound_to_inbox_id as i64).into(),
            );
        })
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_key_has_the_wrong_purpose() {
        let cases: [(fn(&IdentityKeyRequirementTargets) -> KeyID, &str); 2] = [
            (
                |t: &IdentityKeyRequirementTargets| t.encryption_key_bound_to_inbox_id,
                "encryption",
            ),
            (
                |t: &IdentityKeyRequirementTargets| t.authentication_key_id,
                "authentication",
            ),
        ];
        for (key_id, actual) in cases {
            let result = run_identity_key_requirement_creation(|document, targets| {
                document.set("recipientId", targets.identity_id.into());
                document.set("recipientKeyId", (key_id(targets) as i64).into());
            })
            .await;

            assert_matches!(
                result,
                PaidConsensusError {
                    error: ConsensusError::StateError(
                        StateError::ReferencedIdentityKeyRequirementNotMetError(ref e)
                    ),
                    ..
                } if e.document_type_name() == "message"
                    && e.path() == "recipientId"
                    && e.field() == "purpose"
                    && e.required() == "decryption"
                    && e.actual() == actual
            );
        }
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_key_is_bound_to_another_document_type() {
        let result = run_identity_key_requirement_creation(|document, targets| {
            document.set("recipientId", targets.identity_id.into());
            document.set(
                "recipientKeyId",
                (targets.decryption_key_bound_to_message_id as i64).into(),
            );
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedIdentityKeyRequirementNotMetError(ref e)
                ),
                ..
            } if e.document_type_name() == "message"
                && e.path() == "recipientId"
                && e.key_id() == 4
                && e.field() == "boundTo"
                && e.required() == "inbox"
                && e.actual().ends_with(" document type message")
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_referenced_key_has_no_contract_bounds() {
        let result = run_identity_key_requirement_creation(|document, targets| {
            document.set("recipientId", targets.identity_id.into());
            document.set(
                "recipientKeyId",
                (targets.unbound_decryption_key_id as i64).into(),
            );
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedIdentityKeyRequirementNotMetError(ref e)
                ),
                ..
            } if e.field() == "boundTo"
                && e.required() == "inbox"
                && e.actual() == "no contract bounds"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_as_key_not_found_when_required_key_is_missing() {
        // A key that does not exist is still reported as missing, not as unmet
        let result = run_identity_key_requirement_creation(|document, targets| {
            document.set("recipientId", targets.identity_id.into());
            document.set("recipientKeyId", 99i64.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    _
                )),
                ..
            }
        );

        // And an unset key id property is still reported as invalid
        let result = run_identity_key_requirement_creation(|document, targets| {
            document.set("recipientId", targets.identity_id.into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedKeyIdPropertyInvalidError(
                    _
                )),
                ..
            }
        );
    }

    const REFERENCE_VALIDATION_OWNER_KEY_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-key.json";

    /// Committed state the key id reference tests can point at: the writer
    /// (its enabled critical key, its master key disabled in state) and a
    /// second identity in the same state, for the form naming an identity
    /// property.
    struct KeyIdReferenceTargets {
        writer_id: Identifier,
        enabled_key_id: KeyID,
        disabled_key_id: KeyID,
        other_id: Identifier,
        other_enabled_key_id: KeyID,
        other_disabled_key_id: KeyID,
    }

    /// Registers the key id reference fixture at `contract_path` (a `message`
    /// type whose key id property carries `refersTo: identityPublicKey` with
    /// an `identityProperty`), disables the master key of the writer and of
    /// a second identity in state, then creates a `message` document mutated
    /// by the test and returns the execution result.
    async fn run_key_id_reference_creation<F>(
        contract_path: &str,
        mutator: F,
    ) -> StateTransitionExecutionResult
    where
        F: FnOnce(&mut Document, &KeyIdReferenceTargets),
    {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(434);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 959, dash_to_credits!(0.1));
        let (other, _, other_key) = setup_identity(&mut platform, 452, dash_to_credits!(0.1));

        // Key 0 is the master key; documents are signed with the critical key,
        // so disabling it leaves the transition below valid
        for identity_id in [identity.id(), other.id()] {
            platform
                .drive
                .disable_identity_keys(
                    identity_id.to_buffer(),
                    vec![0],
                    1,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to disable the master key");
        }

        let targets = KeyIdReferenceTargets {
            writer_id: identity.id(),
            enabled_key_id: key.id(),
            disabled_key_id: 0,
            other_id: other.id(),
            other_enabled_key_id: other_key.id(),
            other_disabled_key_id: 0,
        };

        let contract = setup_contract(
            &platform.drive,
            contract_path,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let message = contract
            .document_type_for_name("message")
            .expect("expected a message document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = message
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                // The key id property is optional; each test sets what it
                // exercises
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random message document");
        document
            .set_id_for_creation(message, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        mutator(&mut document, &targets);

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                message,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[documents_batch_create_serialized_transition],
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
            .expect("expected to commit transaction");

        processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone()
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_owner_key_reference_names_an_existing_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_OWNER_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("senderKeyId", (targets.enabled_key_id as i64).into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The reference names a key of the writer's own identity, so a key id
    /// the owner does not have is a missing key, whatever other identity may
    /// hold a key under that id: there is no property naming another
    /// identity, so "another identity's key" is not expressible and needs no
    /// test of its own. Refused paid, the identity exists.
    #[tokio::test]
    async fn should_document_creation_fail_when_owner_key_reference_names_a_missing_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_OWNER_KEY_CONTRACT_PATH,
            |document, _| {
                document.set("senderKeyId", 99i64.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    e
                )),
                ..
            } if e.key_id() == 99 && e.path() == "senderKeyId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_owner_key_reference_names_a_disabled_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_OWNER_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("senderKeyId", (targets.disabled_key_id as i64).into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyDisabledError(
                    _
                )),
                ..
            }
        );
    }

    /// The form on a nested property is validated at its dotted path, the
    /// same path the flattened properties and the error report.
    #[tokio::test]
    async fn should_document_creation_fail_when_nested_owner_key_reference_names_a_missing_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_OWNER_KEY_CONTRACT_PATH,
            |document, _| {
                document.set(
                    "meta",
                    dpp::platform_value::platform_value!({ "senderKeyId": 99u32 }),
                );
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    e
                )),
                ..
            } if e.key_id() == 99 && e.path() == "meta.senderKeyId"
        );
    }

    /// An unset key id is not a reference to validate; whether the property
    /// may be absent is the document type's required list (it is optional
    /// in the fixture).
    const REFERENCE_VALIDATION_OWNER_KEY_REQUIREMENTS_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-owner-key-requirements.json";

    /// Registers the owner-key fixture whose `senderKeyId` requires a
    /// decryption key bound to the contract's `inbox` type, adds the keys of
    /// [`IdentityKeyRequirementTargets`] to the writer, then creates a
    /// `message` document mutated by the test and returns the execution
    /// result.
    async fn run_owner_key_requirement_creation<F>(mutator: F) -> StateTransitionExecutionResult
    where
        F: FnOnce(&mut Document, &IdentityKeyRequirementTargets),
    {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let mut rng = StdRng::seed_from_u64(436);

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 960, dash_to_credits!(0.1));

        let contract = setup_contract(
            &platform.drive,
            REFERENCE_VALIDATION_OWNER_KEY_REQUIREMENTS_CONTRACT_PATH,
            None,
            None,
            None::<fn(&mut DataContract)>,
            None,
            None,
        );

        let targets = add_identity_key_requirement_targets(
            &mut platform,
            &identity,
            key.id(),
            contract.id(),
            platform_version,
        );

        let message = contract
            .document_type_for_name("message")
            .expect("expected a message document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = message
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random message document");
        document
            .set_id_for_creation(message, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        mutator(&mut document, &targets);

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                message,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[documents_batch_create_transition
                    .serialize_to_bytes()
                    .expect("expected a serialized create transition")],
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
            .expect("expected to commit transaction");

        processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone()
    }

    /// `keyRequirements` apply to the key id form exactly as to the
    /// identifier form, through the shared key check.
    #[tokio::test]
    async fn should_document_creation_succeed_when_owner_key_meets_its_requirements() {
        let result = run_owner_key_requirement_creation(|document, targets| {
            document.set(
                "senderKeyId",
                (targets.decryption_key_bound_to_inbox_id as i64).into(),
            );
        })
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_owner_key_does_not_meet_its_requirements() {
        let result = run_owner_key_requirement_creation(|document, targets| {
            document.set("senderKeyId", (targets.authentication_key_id as i64).into());
        })
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(
                    StateError::ReferencedIdentityKeyRequirementNotMetError(ref e)
                ),
                ..
            } if e.path() == "senderKeyId" && e.field() == "purpose"
        );
    }

    const REFERENCE_VALIDATION_CREATOR_KEY_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-creator-key.json";
    const REFERENCE_VALIDATION_IDENTITY_PROPERTY_KEY_CONTRACT_PATH: &str =
        "tests/supporting_files/contract/reference-validation/reference-validation-contract-identity-property-key.json";

    /// `$creatorId` on a create names the writer, the document's creator.
    #[tokio::test]
    async fn should_document_creation_succeed_when_creator_key_reference_names_an_existing_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_CREATOR_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("senderKeyId", (targets.enabled_key_id as i64).into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    #[tokio::test]
    async fn should_document_creation_fail_when_creator_key_reference_names_a_missing_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_CREATOR_KEY_CONTRACT_PATH,
            |document, _| {
                document.set("senderKeyId", 99i64.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    e
                )),
                ..
            } if e.key_id() == 99 && e.path() == "senderKeyId"
        );
    }

    /// A property path: `toUserId` carries the identity, `recipientKeyId` the
    /// id of one of its keys.
    #[tokio::test]
    async fn should_document_creation_succeed_when_key_reference_names_an_identity_property() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_IDENTITY_PROPERTY_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("toUserId", targets.other_id.into());
                document.set(
                    "recipientKeyId",
                    (targets.other_enabled_key_id as i64).into(),
                );
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The key is looked up on the named identity, not the writer: the
    /// writer's critical key id is enabled on the writer but names the other
    /// identity's disabled master key when the ids coincide, and a missing
    /// one is missing on the other identity.
    #[tokio::test]
    async fn should_document_creation_fail_when_named_identity_lacks_or_disabled_the_key() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_IDENTITY_PROPERTY_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("toUserId", targets.other_id.into());
                document.set(
                    "recipientKeyId",
                    (targets.other_disabled_key_id as i64).into(),
                );
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyDisabledError(
                    e
                )),
                ..
            } if e.path() == "recipientKeyId"
        );

        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_IDENTITY_PROPERTY_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("toUserId", targets.other_id.into());
                document.set("recipientKeyId", 99i64.into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(
                    e
                )),
                ..
            } if e.key_id() == 99
        );
    }

    /// A key id without the identity it belongs to is refused: the pair is
    /// the reference.
    #[tokio::test]
    async fn should_document_creation_fail_when_key_reference_identity_property_is_not_set() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_IDENTITY_PROPERTY_KEY_CONTRACT_PATH,
            |document, targets| {
                document.set("recipientKeyId", (targets.enabled_key_id as i64).into());
            },
        )
        .await;

        assert_matches!(
            result,
            PaidConsensusError {
                error: ConsensusError::StateError(StateError::ReferencedKeyIdPropertyInvalidError(
                    e
                )),
                ..
            } if e.path() == "recipientKeyId"
        );
    }

    #[tokio::test]
    async fn should_document_creation_succeed_when_owner_key_reference_is_not_set() {
        let result = run_key_id_reference_creation(
            REFERENCE_VALIDATION_OWNER_KEY_CONTRACT_PATH,
            |document, _| {
                document.set("note", "no key named".into());
            },
        )
        .await;

        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }
}
