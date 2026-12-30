//! The upgrade from protocol version 15 to 16 through the block proposal path, on a chain
//! that holds what a network holds when the version activates: identities registered with
//! classical keys, contracts registered with their JSON schemas (one of them keeping its
//! history, one of them declaring a token), documents, platform address balances, token
//! balances and a contested name masternodes are voting on.

#[cfg(test)]
pub(super) mod tests {
    use crate::addresses_with_balance::AddressesWithBalance;
    use crate::dpns_ops::dpns_preorder_and_domain_ops;
    use crate::execution::{continue_chain_for_strategy, run_chain_for_strategy};
    use crate::strategy::{
        ChainExecutionOutcome, ChainExecutionParameters, FailureStrategy, NetworkStrategy,
        StrategyRandomness, UpgradingInfo,
    };
    use dash_platform_macros::stack_size;
    use dpp::block::finalized_epoch_info::v0::getters::FinalizedEpochInfoGettersV0;
    use dpp::block::finalized_epoch_info::v1::getters::FinalizedEpochInfoGettersV1;
    use dpp::block::finalized_epoch_info::FinalizedEpochInfo;
    use dpp::dash_to_credits;
    use dpp::dash_to_duffs;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
    use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
    use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
    use dpp::data_contract::config::v0::DataContractConfigSettersV0;
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::data_contract::document_type::random_document::{
        DocumentFieldFillSize, DocumentFieldFillType,
    };
    use dpp::data_contract::DataContract;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, KeyType};
    use dpp::platform_value::{Identifier, Value};
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
    use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
    use dpp::state_transition::{StateTransition, StateTransitionType};
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::tests::json_document::json_document_to_created_contract;
    use dpp::tokens::token_event::TokenEvent;
    use dpp::util::strings::convert_to_homograph_safe_chars;
    use dpp::version::{PlatformVersion, ProtocolVersion};
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use drive::drive::address_funds::queries::{ADDRESS_PUBLIC_KEYS_U8, CLEAR_ADDRESS_POOL_U8};
    use drive::drive::prefunded_specialized_balances::PREFUNDED_BALANCES_FOR_TOKEN_ORDERS;
    use drive::drive::tokens::paths::TOKEN_ORDER_ESCROW_KEY;
    use drive::drive::votes::emergency_switch::paths::EMERGENCY_SWITCHES_TREE_KEY;
    use drive::drive::votes::resolved::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePollWithContractInfo;
    use drive::drive::{Drive, RootTree};
    use drive::grovedb::{GroveDb, PathQuery, Query, SizedQuery};
    use drive::util::object_size_info::DataContractOwnedResolvedInfo;
    use drive_abci::abci::app::FullAbciApplication;
    use drive_abci::config::{
        ChainLockConfig, ExecutionConfig, InstantLockConfig, PlatformConfig, PlatformTestConfig,
        ValidatorSetConfig,
    };
    use drive_abci::platform_types::masternode::payout_address::payout_hash;
    use drive_abci::platform_types::platform::Platform;
    use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
    use drive_abci::rpc::core::MockCoreRPCLike;
    use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use rand::prelude::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::{BTreeMap, BTreeSet};
    use strategy_tests::frequency::Frequency;
    use strategy_tests::operations::{
        DocumentAction, DocumentOp, Operation, OperationType, ResourceVoteOp, TokenOp, VoteAction,
    };
    use strategy_tests::transitions::create_state_transitions_for_identities;
    use strategy_tests::{IdentityInsertInfo, StartAddresses, StartIdentities, Strategy};

    pub(in crate::test_cases) const BLOCKS_PER_EPOCH: u64 = 60;
    const CONTESTED_LABEL: &str = "quantum";

    /// What a node has committed about the upgrade.
    #[derive(Debug, Clone, PartialEq)]
    struct Committed {
        height: u64,
        epoch_index: u16,
        current_protocol_version: ProtocolVersion,
        next_epoch_protocol_version: ProtocolVersion,
        app_hash: Option<[u8; 32]>,
    }

    fn committed(platform: &Platform<MockCoreRPCLike>) -> Committed {
        let state = platform.state.load();
        Committed {
            height: state.last_committed_block_height(),
            epoch_index: state.last_committed_block_epoch().index,
            current_protocol_version: state.current_protocol_version_in_consensus(),
            next_epoch_protocol_version: state.next_epoch_protocol_version(),
            app_hash: state.last_committed_block_app_hash(),
        }
    }

    /// The hash each key of the tree at `path` authenticates to, from a proof of the keys. The
    /// hash of a key holding a tree commits to everything stored beneath it, however deep.
    fn hashes_under(
        drive: &Drive,
        path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> BTreeMap<Vec<u8>, [u8; 32]> {
        let grove_version = &platform_version.drive.grove_version;
        let query = PathQuery::new(path, SizedQuery::new(Query::new_range_full(), None, None));
        let proof = drive
            .grove
            .get_proved_path_query(&query, None, None, grove_version)
            .unwrap()
            .expect("expected to prove the keys of the tree");
        let (_, proved) = GroveDb::verify_query_raw(&proof, &query, grove_version)
            .expect("expected the proof of the keys to verify");
        proved
            .into_iter()
            .map(|proved| (proved.key, proved.proof))
            .collect()
    }

    /// The keys of `after` that `before` does not hold, once every key of `before` is shown to
    /// authenticate to the same hash in `after`.
    fn keys_added(
        tree: &str,
        before: &BTreeMap<Vec<u8>, [u8; 32]>,
        after: &BTreeMap<Vec<u8>, [u8; 32]>,
    ) -> BTreeSet<Vec<u8>> {
        for (key, hash) in before {
            assert_eq!(
                after.get(key),
                Some(hash),
                "{tree}: what key {} held before the upgrade changed in the first block of \
                 protocol version 16",
                hex::encode(key)
            );
        }
        after
            .keys()
            .filter(|key| !before.contains_key(*key))
            .cloned()
            .collect()
    }

    /// What the state held before the first block of protocol version 16, by the hash each
    /// part authenticates to.
    struct StateBefore {
        root: BTreeMap<Vec<u8>, [u8; 32]>,
        tokens: BTreeMap<Vec<u8>, [u8; 32]>,
        prefunded_balances: BTreeMap<Vec<u8>, [u8; 32]>,
        votes: BTreeMap<Vec<u8>, [u8; 32]>,
        address_balances: BTreeMap<Vec<u8>, [u8; 32]>,
        non_unique_key_hashes: BTreeMap<Vec<u8>, [u8; 32]>,
        /// For each contract, the hash of the contract itself (key 0) and of its documents
        /// (key 1).
        contracts: BTreeMap<Vec<u8>, BTreeMap<Vec<u8>, [u8; 32]>>,
        /// DashPay's documents (its key 1), by the hash of each document type's tree.
        dashpay_document_types: BTreeMap<Vec<u8>, [u8; 32]>,
    }

    fn state_by_hash(drive: &Drive, platform_version: &PlatformVersion) -> StateBefore {
        let under = |root: RootTree| hashes_under(drive, vec![vec![root as u8]], platform_version);
        let contracts = under(RootTree::DataContractDocuments)
            .into_keys()
            .map(|contract_id| {
                let parts = hashes_under(
                    drive,
                    vec![
                        vec![RootTree::DataContractDocuments as u8],
                        contract_id.clone(),
                    ],
                    platform_version,
                );
                (contract_id, parts)
            })
            .collect();
        let dashpay_document_types = hashes_under(
            drive,
            vec![
                vec![RootTree::DataContractDocuments as u8],
                SystemDataContract::Dashpay.id().to_vec(),
                vec![1],
            ],
            platform_version,
        );
        StateBefore {
            root: hashes_under(drive, vec![], platform_version),
            tokens: under(RootTree::Tokens),
            prefunded_balances: under(RootTree::PreFundedSpecializedBalances),
            votes: under(RootTree::Votes),
            address_balances: under(RootTree::AddressBalances),
            non_unique_key_hashes: under(RootTree::NonUniquePublicKeyKeyHashesToIdentities),
            contracts,
            dashpay_document_types,
        }
    }

    /// The `preorder` and the `domain` of `owner_id` for the contested label, as the DPNS
    /// contract of `platform_version` declares them.
    fn contested_name_ops(
        dpns_contract: &DataContract,
        owner_id: Identifier,
        salt: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> (Operation, Operation) {
        let (preorder, mut domain) = dpns_preorder_and_domain_ops(
            dpns_contract,
            owner_id,
            CONTESTED_LABEL,
            salt,
            platform_version,
        );
        // Stated, so that the random fill of what is left open does not allow subdomains: a
        // name under `dash` may not
        if let DocumentAction::DocumentActionInsertSpecific(values, ..) = &mut domain.action {
            values.insert(
                "subdomainRules".into(),
                BTreeMap::from([("allowSubdomains", Value::Bool(false))]).into(),
            );
        }
        (
            once_per_block(OperationType::Document(preorder)),
            once_per_block(OperationType::Document(domain)),
        )
    }

    fn once_per_block(op_type: OperationType) -> Operation {
        Operation {
            op_type,
            frequency: Frequency {
                times_per_block_range: 1..2,
                chance_per_block: None,
            },
        }
    }

    /// The parameters that continue the chain of `outcome` for `block_count` blocks, and the
    /// strategy it ended with, signing with the keys it ended with and running `operations`.
    pub(in crate::test_cases) fn continuation(
        outcome: &ChainExecutionOutcome,
        block_count: u64,
        operations: Vec<Operation>,
    ) -> (ChainExecutionParameters, NetworkStrategy) {
        let parameters = ChainExecutionParameters {
            block_start: outcome
                .abci_app
                .platform
                .state
                .load()
                .last_committed_block_height()
                + 1,
            core_height_start: 1,
            block_count,
            proposers: outcome.proposers.clone(),
            validator_quorums: outcome.validator_quorums.clone(),
            current_validator_quorum_hash: outcome.current_validator_quorum_hash,
            instant_lock_quorums: outcome.instant_lock_quorums.clone(),
            current_proposer_versions: Some(outcome.current_proposer_versions.clone()),
            current_identity_nonce_counter: outcome.identity_nonce_counter.clone(),
            current_identity_contract_nonce_counter: outcome
                .identity_contract_nonce_counter
                .clone(),
            current_votes: BTreeMap::default(),
            start_time_ms: outcome.strategy.start_time_ms,
            current_time_ms: outcome.end_time_ms,
            current_identities: outcome.identities.clone(),
            current_addresses_with_balance: outcome.addresses_with_balance.clone(),
        };
        let mut strategy = outcome.strategy.clone();
        // The contracts are registered: a chain carried on registers no contract again
        strategy.strategy.start_contracts = vec![];
        strategy.strategy.operations = operations;
        strategy.strategy.signer = Some(outcome.signer.clone());
        strategy.strategy.identity_inserts = IdentityInsertInfo::default();
        strategy.failure_testing = None;
        (parameters, strategy)
    }

    /// Asserts that every transition of `outcome` was executed, and returns how many of each
    /// type were.
    fn assert_every_transition_succeeded(
        outcome: &ChainExecutionOutcome,
        stage: &str,
    ) -> BTreeMap<u8, usize> {
        if committed(outcome.abci_app.platform).current_protocol_version == 15 {
            assert_eq!(outcome.archive_fees, 0, "{stage}");
        }
        let mut count = BTreeMap::new();
        for (height, results) in &outcome.state_transition_results_per_block {
            for (transition, result) in results {
                assert_eq!(
                    result.code,
                    0,
                    "{stage}, block {height}: a {:?} was refused with code {}: {}",
                    transition.state_transition_type(),
                    result.code,
                    result.info
                );
                *count
                    .entry(transition.state_transition_type() as u8)
                    .or_default() += 1;
            }
        }
        count
    }

    /// How many documents of the DPNS contract the blocks of `outcome` executed: a transition
    /// a proposer leaves out of its block is in no result.
    fn dpns_documents_executed(outcome: &ChainExecutionOutcome) -> usize {
        outcome
            .state_transition_results_per_block
            .values()
            .flatten()
            .filter_map(|(transition, _)| match transition {
                StateTransition::Batch(batch) => Some(batch),
                _ => None,
            })
            .flat_map(|batch| batch.transitions_iter())
            .filter(|batched| {
                matches!(
                    batched,
                    BatchedTransitionRef::Document(document)
                        if document.base().data_contract_id() == SystemDataContract::DPNS.id()
                )
            })
            .count()
    }

    pub(in crate::test_cases) fn config() -> PlatformConfig {
        PlatformConfig {
            validator_set: ValidatorSetConfig {
                quorum_size: 30,
                ..Default::default()
            },
            chain_lock: ChainLockConfig::default_100_67(),
            instant_lock: InstantLockConfig::default_100_67(),
            execution: ExecutionConfig {
                verify_sum_trees: true,
                epoch_time_length_s: BLOCKS_PER_EPOCH,
                ..Default::default()
            },
            block_spacing_ms: 1_000,
            testing_configs: PlatformTestConfig {
                store_platform_state: true,
                ..PlatformTestConfig::default_minimal_verifications()
            },
            ..Default::default()
        }
    }

    /// What the chain is run with, and what the test reads back.
    struct Fixture {
        strategy: NetworkStrategy,
        owner_id: Identifier,
        recipient_id: Identifier,
        dpns_contract: DataContract,
        preorders: Vec<Operation>,
        domains: Vec<Operation>,
    }

    /// Two identities with classical keys, a contract keeping its history with a document
    /// type keeping its history, a contract declaring a token and listed in the keyword search
    /// contract, platform addresses, and a name both identities ask for.
    async fn fixture(platform: &Platform<MockCoreRPCLike>) -> Fixture {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut rng = StdRng::seed_from_u64(1516);
        let mut signer = SimpleSigner::default();

        let (mut owner, owner_keys) = Identity::random_identity_with_main_keys_with_private_key::<
            Vec<_>,
        >(3, &mut rng, version_15)
        .expect("expected an identity");
        let (mut recipient, recipient_keys) =
            Identity::random_identity_with_main_keys_with_private_key::<Vec<_>>(
                3, &mut rng, version_15,
            )
            .expect("expected an identity");
        signer.add_identity_public_keys(owner_keys);
        signer.add_identity_public_keys(recipient_keys);
        let start_identities: Vec<(Identity, Option<StateTransition>)> =
            create_state_transitions_for_identities(
                vec![&mut owner, &mut recipient],
                &(dash_to_duffs!(10)..=dash_to_duffs!(10)),
                &mut signer,
                &mut rng,
                version_15,
            )
            .await
            .into_iter()
            .map(|(identity, transition)| (identity, Some(transition)))
            .collect();
        for (identity, _) in &start_identities {
            assert!(
                identity
                    .public_keys()
                    .values()
                    .all(|key| key.key_type() == KeyType::ECDSA_SECP256K1
                        || key.key_type() == KeyType::ECDSA_HASH160
                        || key.key_type() == KeyType::BLS12_381),
                "an identity of protocol version 15 holds classical keys"
            );
        }
        let (owner_id, recipient_id) = (owner.id(), recipient.id());

        let mut notes = json_document_to_created_contract(
            "tests/supporting_files/contract/note/note-contract-keep-history.json",
            1,
            false,
            version_15,
        )
        .expect("expected the note contract");
        notes
            .data_contract_mut()
            .config_mut()
            .set_keeps_history(true);
        let note_op = |action| {
            once_per_block(OperationType::Document(DocumentOp {
                contract: notes.data_contract().clone(),
                document_type: notes
                    .data_contract()
                    .document_type_for_name("note")
                    .expect("expected the note document type")
                    .to_owned_document_type(),
                action,
            }))
        };
        let note_insert = note_op(DocumentAction::DocumentActionInsertRandom(
            DocumentFieldFillType::FillIfNotRequired,
            DocumentFieldFillSize::AnyDocumentFillSize,
        ));
        let note_replace = note_op(DocumentAction::DocumentActionReplaceRandom);

        let mut tokens = json_document_to_created_contract(
            "tests/supporting_files/contract/basic-token/basic-token.json",
            2,
            true,
            version_15,
        )
        .expect("expected the token contract");
        let token_contract = tokens.data_contract_mut();
        token_contract
            .token_configuration_mut(0)
            .expect("expected the token configuration")
            .distribution_rules_mut()
            .set_minting_allow_choosing_destination(true);
        token_contract.set_owner_id(owner_id);
        token_contract.set_id(DataContract::generate_data_contract_id_v0(owner_id, 2));
        token_contract.set_keywords(vec!["points".to_string()]);
        token_contract.set_description(Some("the points of the notes".to_string()));
        let token_mint = once_per_block(OperationType::Token(TokenOp {
            contract: token_contract.clone(),
            token_id: token_contract.token_id(0).expect("expected the token id"),
            token_pos: 0,
            use_identity_with_id: Some(owner_id),
            action: TokenEvent::Mint(1000, recipient_id, None),
        }));

        let address_funding = once_per_block(OperationType::AddressFundingFromCoreAssetLock(
            dash_to_credits!(20)..=dash_to_credits!(20),
        ));
        let address_transfer = once_per_block(OperationType::AddressTransfer(
            dash_to_credits!(5)..=dash_to_credits!(5),
            1..=2,
            Some(0.2),
            None,
        ));

        let dpns_contract = platform
            .drive
            .cache
            .system_data_contracts
            .load_dpns(version_15)
            .expect("expected the DPNS contract")
            .as_ref()
            .clone();
        let (preorders, domains) = [(owner_id, [1u8; 32]), (recipient_id, [2u8; 32])]
            .into_iter()
            .map(|(id, salt)| contested_name_ops(&dpns_contract, id, salt, version_15))
            .unzip();

        let strategy = NetworkStrategy {
            strategy: Strategy {
                start_contracts: vec![(notes, None), (tokens, None)],
                operations: vec![
                    note_insert,
                    note_replace,
                    token_mint,
                    address_funding,
                    address_transfer,
                ],
                start_identities: StartIdentities {
                    hard_coded: start_identities,
                    ..Default::default()
                },
                start_addresses: StartAddresses::default(),
                identity_inserts: IdentityInsertInfo::default(),
                identity_contract_nonce_gaps: None,
                signer: Some(signer),
            },
            total_hpmns: 50,
            extra_normal_mns: 0,
            validator_quorum_count: 24,
            chain_lock_quorum_count: 24,
            upgrading_info: Some(UpgradingInfo {
                current_protocol_version: 15,
                proposed_protocol_versions_with_weight: vec![(16, 1)],
                upgrade_three_quarters_life: 0.0,
            }),
            proposer_strategy: Default::default(),
            rotate_quorums: false,
            failure_testing: None,
            query_testing: None,
            verify_state_transition_results: true,
            sign_instant_locks: true,
            ..Default::default()
        };
        Fixture {
            strategy,
            owner_id,
            recipient_id,
            dpns_contract,
            preorders,
            domains,
        }
    }

    /// A masternode vote for `towards` on the contested name.
    fn vote_op(dpns_contract: &DataContract, towards: Identifier) -> Operation {
        Operation {
            op_type: OperationType::ResourceVote(ResourceVoteOp {
                resolved_vote_poll: ContestedDocumentResourceVotePollWithContractInfo {
                    contract: DataContractOwnedResolvedInfo::OwnedDataContract(
                        dpns_contract.clone(),
                    ),
                    document_type_name: "domain".to_string(),
                    index_name: "parentNameAndLabel".to_string(),
                    index_values: vec![
                        "dash".into(),
                        convert_to_homograph_safe_chars(CONTESTED_LABEL).into(),
                    ],
                },
                action: VoteAction {
                    vote_choices_with_weights: vec![
                        (ResourceVoteChoice::TowardsIdentity(towards), 2),
                        (ResourceVoteChoice::Abstain, 1),
                    ],
                },
            }),
            frequency: Frequency {
                times_per_block_range: 1..2,
                chance_per_block: None,
            },
        }
    }

    /// Runs epoch 0 at protocol version 15 and the first block of epoch 1, which locks
    /// version 16 in. Returns the chain there with the operations every later block runs.
    async fn run_to_lock_in<'a>(
        platform: &'a mut Platform<MockCoreRPCLike>,
        fixture: &Fixture,
        config: &PlatformConfig,
    ) -> (ChainExecutionOutcome<'a>, Vec<Operation>) {
        let mut voting_signer = Some(SimpleSigner::default());

        // Block 1 registers the identities and the contracts, and runs no operation
        let outcome = run_chain_for_strategy(
            platform,
            1,
            fixture.strategy.clone(),
            config.clone(),
            15,
            &mut voting_signer,
            &mut None,
        )
        .await;
        assert_every_transition_succeeded(&outcome, "registration");
        // The operations hold the contracts under the ids they were registered with, each
        // by the identity the chain picked for it: the token is minted by its contract's
        // owner, to the other identity
        let mut operations = outcome.strategy.strategy.operations.clone();
        for operation in operations.iter_mut() {
            let OperationType::Token(token_op) = &mut operation.op_type else {
                continue;
            };
            let owner = outcome
                .strategy
                .strategy
                .start_contracts
                .iter()
                .map(|(created, _)| created.data_contract())
                .find(|contract| contract.id() == token_op.contract.id())
                .expect("expected the token contract among the registered ones")
                .owner_id();
            let other = if owner == fixture.owner_id {
                fixture.recipient_id
            } else {
                fixture.owner_id
            };
            token_op.contract.set_owner_id(owner);
            token_op.use_identity_with_id = Some(owner);
            token_op.action = TokenEvent::Mint(1000, other, None);
        }

        // Block 2 runs the operations for the first time, with the two preorders
        let mut preorder = operations.clone();
        preorder.extend(fixture.preorders.iter().cloned());
        let (parameters, strategy) = continuation(&outcome, 1, preorder);
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            parameters,
            strategy,
            config.clone(),
            StrategyRandomness::SeedEntropy(2),
        )
        .await;
        assert_every_transition_succeeded(&outcome, "preorder");
        assert_eq!(dpns_documents_executed(&outcome), 2, "both preorders");

        // Block 3 reveals both preorders: the name is contested from here on
        let mut reveal = operations.clone();
        reveal.extend(fixture.domains.iter().cloned());
        let (parameters, strategy) = continuation(&outcome, 1, reveal);
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            parameters,
            strategy,
            config.clone(),
            StrategyRandomness::SeedEntropy(3),
        )
        .await;
        assert_every_transition_succeeded(&outcome, "reveal");
        assert_eq!(dpns_documents_executed(&outcome), 2, "both domains");

        // The rest of epoch 0, masternodes voting on the name
        operations.push(vote_op(&fixture.dpns_contract, fixture.owner_id));
        let (parameters, mut strategy) =
            continuation(&outcome, BLOCKS_PER_EPOCH - 3, operations.clone());
        let voting_signer = voting_signer.expect("expected the masternode voting keys");
        let signer = strategy
            .strategy
            .signer
            .as_mut()
            .expect("expected the signer");
        signer.private_keys.extend(voting_signer.private_keys);
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            parameters,
            strategy,
            config.clone(),
            StrategyRandomness::SeedEntropy(4),
        )
        .await;
        let executed = assert_every_transition_succeeded(&outcome, "epoch 0");
        // The contest exists, with the identity voted for among its contenders: a vote on
        // anything else is refused
        assert!(
            executed
                .get(&(StateTransitionType::MasternodeVote as u8))
                .copied()
                .unwrap_or_default()
                >= 10,
            "{executed:?}"
        );
        let at = committed(outcome.abci_app.platform);
        assert_eq!(
            (
                at.epoch_index,
                at.current_protocol_version,
                at.next_epoch_protocol_version
            ),
            (0, 15, 15)
        );

        // The first block of epoch 1 tallies the signals: 16 is locked in, 15 still runs
        let (parameters, strategy) = continuation(&outcome, 1, operations.clone());
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            parameters,
            strategy,
            config.clone(),
            StrategyRandomness::SeedEntropy(5),
        )
        .await;
        assert_every_transition_succeeded(&outcome, "lock-in");
        let at = committed(outcome.abci_app.platform);
        assert_eq!(
            (
                at.epoch_index,
                at.current_protocol_version,
                at.next_epoch_protocol_version
            ),
            (1, 15, 16)
        );
        (outcome, operations)
    }

    /// A chain that holds identities, contracts, documents, address balances, token balances
    /// and a contested name at protocol version 15 activates version 16:
    ///
    /// * the block that locks 16 in, and every block of that epoch, still runs 15, and none
    ///   of what 16 adds is in state;
    /// * the first block of the next epoch runs 16. It adds the emergency switches and the tree
    ///   of the public keys stored for platform addresses, replaces the DashPay and the keyword
    ///   search contract with their next versions, and rewrites every stored contract to its
    ///   typed definitions. The token marketplace's escrow trees and its contract come
    ///   with protocol version 18, so 16 adds neither. Beside that it writes only what the first block of any epoch writes:
    ///   every identity, key, document, address balance, token balance and vote is held as
    ///   it was;
    /// * a node restarted after the lock-in block, whose first candidate of the activation
    ///   block is not finalized, commits the app hashes of a node that ran straight through;
    /// * after the activation the identities sign with the classical keys they hold, the
    ///   contracts take documents built from the contract as state holds it now, tokens are
    ///   minted, platform addresses are spent, masternodes vote on the name contested before
    ///   the upgrade and new identities are registered, every transition proved;
    /// * a node restarted after the activation holds the same state.
    // Twice the stack of the tests beside it: with a shadow (`DRIVE_TEST_SHADOW`) an
    // unoptimized build does not fit this chain in 4 MiB.
    #[stack_size(8 * 1024 * 1024)]
    #[test]
    async fn run_chain_v15_to_v16_keeps_populated_state_and_survives_a_rejected_round_and_restarts()
    {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
        let config = config();

        // The control node runs straight through the activation
        let (control_at_lock_in, control_before_activation, control_at_activation) = {
            let mut platform = TestPlatformBuilder::new()
                .with_config(config.clone())
                .with_initial_protocol_version(15)
                .build_with_mock_rpc();
            let fixture = fixture(&platform).await;
            let (outcome, operations) = run_to_lock_in(&mut platform, &fixture, &config).await;
            let at_lock_in = committed(outcome.abci_app.platform);

            let (parameters, strategy) =
                continuation(&outcome, BLOCKS_PER_EPOCH - 1, operations.clone());
            let outcome = continue_chain_for_strategy(
                outcome.abci_app,
                parameters,
                strategy,
                config.clone(),
                StrategyRandomness::SeedEntropy(6),
            )
            .await;
            assert_every_transition_succeeded(&outcome, "control, epoch 1");
            let before_activation = committed(outcome.abci_app.platform);

            let (parameters, strategy) = continuation(&outcome, 1, vec![]);
            let outcome = continue_chain_for_strategy(
                outcome.abci_app,
                parameters,
                strategy,
                config.clone(),
                StrategyRandomness::SeedEntropy(7),
            )
            .await;
            (
                at_lock_in,
                before_activation,
                committed(outcome.abci_app.platform),
            )
        };
        assert_eq!(
            (
                control_at_activation.epoch_index,
                control_at_activation.current_protocol_version,
                control_at_activation.next_epoch_protocol_version
            ),
            (2, 16, 16)
        );

        // The node under test restarts after the lock-in block
        let mut platform = TestPlatformBuilder::new()
            .with_config(config.clone())
            .with_initial_protocol_version(15)
            .build_with_mock_rpc();
        let fixture = fixture(&platform).await;
        let (outcome, operations) = run_to_lock_in(&mut platform, &fixture, &config).await;
        assert_eq!(committed(outcome.abci_app.platform), control_at_lock_in);
        let (parameters, strategy) =
            continuation(&outcome, BLOCKS_PER_EPOCH - 1, operations.clone());
        drop(outcome);
        let TempPlatform {
            platform: mut stopped,
            tempdir,
        } = platform;
        let core_rpc = std::mem::take(&mut stopped.core_rpc);
        drop(stopped);
        let mut platform = TempPlatform::open_with_tempdir(tempdir, config.clone());
        platform.platform.core_rpc = core_rpc;
        assert_eq!(
            committed(&platform.platform),
            control_at_lock_in,
            "a node restarted after the lock-in block holds what it committed"
        );

        let root_hash = |drive: &Drive| {
            drive
                .grove
                .root_hash(None, &version_16.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        };

        // The rest of epoch 1 still runs protocol version 15
        let (at, root, contract_ids) = {
            let outcome = continue_chain_for_strategy(
                FullAbciApplication::new(&platform.platform),
                parameters,
                strategy,
                config.clone(),
                StrategyRandomness::SeedEntropy(6),
            )
            .await;
            assert_every_transition_succeeded(&outcome, "epoch 1");
            assert_eq!(
                committed(outcome.abci_app.platform),
                control_before_activation
            );
            let drive = &outcome.abci_app.platform.drive;
            let before = state_by_hash(drive, version_15);
            // The state the activation has to keep is there: the notes, the tokens minted
            // to the identity that does not own their contract, and the funded addresses
            let mut notes = 0;
            let mut minted = 0;
            let mut minted_token = None;
            for operation in &operations {
                match &operation.op_type {
                    OperationType::Document(document_op) => {
                        notes = hashes_under(
                            drive,
                            vec![
                                vec![RootTree::DataContractDocuments as u8],
                                document_op.contract.id().to_vec(),
                                vec![1],
                                document_op.document_type.name().as_bytes().to_vec(),
                                vec![0],
                            ],
                            version_15,
                        )
                        .len();
                    }
                    OperationType::Token(token_op) => {
                        let TokenEvent::Mint(_, recipient, _) = &token_op.action else {
                            panic!("expected the token operation to mint");
                        };
                        minted_token = Some((token_op.token_id.to_buffer(), recipient.to_buffer()));
                        minted = drive
                            .fetch_identity_token_balance(
                                token_op.token_id.to_buffer(),
                                recipient.to_buffer(),
                                None,
                                version_15,
                            )
                            .expect("expected to fetch the token balance")
                            .unwrap_or_default();
                    }
                    _ => {}
                }
            }
            assert!(notes >= 100, "{notes} notes");
            let keyword_search_id = SystemDataContract::KeywordSearch.id().to_vec();
            for document_type in ["contractKeywords", "shortDescription", "fullDescription"] {
                let entries = hashes_under(
                    drive,
                    vec![
                        vec![RootTree::DataContractDocuments as u8],
                        keyword_search_id.clone(),
                        vec![1],
                        document_type.as_bytes().to_vec(),
                        vec![0],
                    ],
                    version_15,
                )
                .len();
                assert_eq!(entries, 1, "{document_type} entries");
            }
            assert!(minted >= 100_000, "{minted} tokens minted");
            let addresses = hashes_under(
                drive,
                vec![
                    vec![RootTree::AddressBalances as u8],
                    vec![CLEAR_ADDRESS_POOL_U8],
                ],
                version_15,
            )
            .len();
            assert!(addresses >= 50, "{addresses} addresses");
            for (tree, key) in [
                (&before.tokens, TOKEN_ORDER_ESCROW_KEY),
                (
                    &before.prefunded_balances,
                    PREFUNDED_BALANCES_FOR_TOKEN_ORDERS,
                ),
                (&before.votes, EMERGENCY_SWITCHES_TREE_KEY as u8),
                (&before.address_balances, ADDRESS_PUBLIC_KEYS_U8),
            ] {
                assert!(
                    !tree.contains_key([key].as_slice()),
                    "protocol version 15 must not hold what 16 adds"
                );
            }
            let token_market_id = SystemDataContract::TokenMarket.id().to_vec();
            assert!(!before.contracts.contains_key(&token_market_id));
            let key_exchange_id = SystemDataContract::KeyExchange.id().to_vec();
            assert!(!before.contracts.contains_key(&key_exchange_id));
            // The system contracts, the two registered ones, each held with its schemas
            assert!(before.contracts.len() >= 12, "{}", before.contracts.len());
            let contracts_before: BTreeMap<Vec<u8>, DataContract> = before
                .contracts
                .keys()
                .map(|id| {
                    let contract = drive
                        .fetch_contract(
                            id.as_slice().try_into().expect("expected a contract id"),
                            None,
                            None,
                            None,
                            version_15,
                        )
                        .value
                        .expect("expected to fetch the contract")
                        .expect("expected the contract")
                        .contract
                        .clone();
                    (id.clone(), contract)
                })
                .collect();
            let identities_before: Vec<_> = [fixture.owner_id, fixture.recipient_id]
                .into_iter()
                .map(|id| {
                    drive
                        .fetch_full_identity(id.to_buffer(), None, version_15)
                        .expect("expected to fetch the identity")
                        .expect("expected the identity")
                })
                .collect();

            // The activation block, without transitions: its first candidate is not finalized
            let (parameters, mut strategy) = continuation(&outcome, 1, vec![]);
            strategy.failure_testing = Some(FailureStrategy {
                rounds_before_successful_block: Some(1),
                ..Default::default()
            });
            let outcome = continue_chain_for_strategy(
                outcome.abci_app,
                parameters,
                strategy,
                config.clone(),
                StrategyRandomness::SeedEntropy(7),
            )
            .await;
            assert_eq!(
            committed(outcome.abci_app.platform),
            control_at_activation,
            "a node restarted after the lock-in block, whose first candidate of the activation \
             block is not finalized, commits what a node that ran straight through commits"
        );
            let drive = &outcome.abci_app.platform.drive;
            let after = state_by_hash(drive, version_16);

            // What the first block of 16 adds, and nothing else beside it: no escrow tree of
            // the token marketplace, which starts with protocol version 18
            assert_eq!(
                keys_added("tokens", &before.tokens, &after.tokens),
                BTreeSet::new()
            );
            assert_eq!(
                keys_added(
                    "prefunded specialized balances",
                    &before.prefunded_balances,
                    &after.prefunded_balances
                ),
                BTreeSet::new()
            );
            assert_eq!(
                keys_added("votes", &before.votes, &after.votes),
                BTreeSet::from([vec![EMERGENCY_SWITCHES_TREE_KEY as u8]])
            );
            assert_eq!(
                keys_added(
                    "address balances",
                    &before.address_balances,
                    &after.address_balances
                ),
                BTreeSet::from([vec![ADDRESS_PUBLIC_KEYS_U8]])
            );
            // The masternode identities, by the hashes of their owner and payout keys (v16 note
            // 53). Those created before 16 were not listed under them
            let masternode_key_hashes: BTreeSet<Vec<u8>> = outcome
                .abci_app
                .platform
                .state
                .load()
                .full_masternode_list()
                .values()
                .flat_map(|masternode| {
                    [
                        masternode.state.owner_address,
                        payout_hash(masternode.state.payout_address.as_ref()),
                    ]
                })
                .flatten()
                .map(|hash| hash.to_vec())
                .collect();
            assert!(!masternode_key_hashes.is_empty());
            assert_eq!(
                keys_added(
                    "hashes of keys that are not unique",
                    &before.non_unique_key_hashes,
                    &after.non_unique_key_hashes
                ),
                masternode_key_hashes
            );
            assert!(drive
                .fetch_emergency_switch_statuses(None, version_16)
                .expect("expected to read the emergency switch statuses")
                .is_empty());

            // Every contract is rewritten to its definitions, the contract it was, and the
            // documents under it are untouched. One contract is added: the key exchange
            // contract (v16 note 25), stored as its definitions like the others; the token
            // market contract comes with protocol version 18. Two contracts are replaced:
            // DashPay is its v4 from this version (v16 note 22) and the keyword search contract
            // its v2 (v16 note 51), so the version each is stored with (key 2) changes with it,
            // and its documents do not
            let dashpay_id = SystemDataContract::Dashpay.id().to_vec();
            let replacements: BTreeMap<Vec<u8>, DataContract> = [
                (SystemDataContract::Dashpay, 3, 4),
                (SystemDataContract::KeywordSearch, 1, 2),
            ]
            .into_iter()
            .map(|(contract, version_before, version_after)| {
                let id = contract.id().to_vec();
                let replacement = load_system_data_contract(contract, version_16)
                    .expect("expected to load the contract that replaces the stored one");
                assert_eq!(contracts_before[&id].version(), version_before);
                assert_eq!(replacement.version(), version_after);
                (id, replacement)
            })
            .collect();
            assert_eq!(
                after.contracts.keys().collect::<BTreeSet<_>>(),
                before
                    .contracts
                    .keys()
                    .chain([&key_exchange_id])
                    .collect::<BTreeSet<_>>()
            );
            assert!(!after.contracts.contains_key(&token_market_id));
            // DashPay's document types are as they were, and v4 adds one: the private
            // `privateContactRequestV2`, its stores created empty
            assert_eq!(
                keys_added(
                    "DashPay document types",
                    &before.dashpay_document_types,
                    &after.dashpay_document_types,
                ),
                BTreeSet::from([b"privateContactRequestV2".to_vec()])
            );
            let key_exchange = drive
                .fetch_contract(
                    SystemDataContract::KeyExchange.id().to_buffer(),
                    None,
                    None,
                    None,
                    version_16,
                )
                .value
                .expect("expected to fetch the key exchange contract")
                .expect("expected the key exchange contract");
            assert!(key_exchange.contract.is_held_as_definitions());
            assert!(key_exchange.contract.declares_the_same_as(
                &load_system_data_contract(SystemDataContract::KeyExchange, version_16)
                    .expect("expected to load the key exchange contract"),
                version_16
            ));
            for (id, parts_before) in &before.contracts {
                let parts_after = &after.contracts[id];
                assert_eq!(
                    parts_after.keys().collect::<Vec<_>>(),
                    parts_before.keys().collect::<Vec<_>>()
                );
                assert_ne!(
                    parts_after[[0].as_slice()],
                    parts_before[[0].as_slice()],
                    "contract {} must be rewritten",
                    hex::encode(id)
                );
                // Everything else under the contract: its documents (key 1) and its version
                // (key 2). DashPay v4 adds the private `privateContactRequestV2` type, whose
                // stores the upgrade creates, so DashPay's documents are compared by type above.
                // The other replaced contract, the keyword search contract, adds no type: its
                // documents are compared like those of a contract that is not replaced
                let replacement = replacements.get(id);
                for (key, hash) in parts_before {
                    if replacement.is_some() && key.as_slice() == [2] {
                        assert_ne!(
                            parts_after.get(key),
                            Some(hash),
                            "the version contract {} is stored with must change",
                            hex::encode(id)
                        );
                    } else if *id == dashpay_id && key.as_slice() == [1] {
                        continue;
                    } else if key.as_slice() != [0] {
                        assert_eq!(
                            parts_after.get(key),
                            Some(hash),
                            "what contract {} holds at key {} must be as it was",
                            hex::encode(id),
                            hex::encode(key)
                        );
                    }
                }
                let rewritten = drive
                    .fetch_contract(
                        id.as_slice().try_into().expect("expected a contract id"),
                        None,
                        None,
                        None,
                        version_16,
                    )
                    .value
                    .expect("expected to fetch the contract")
                    .expect("expected the contract");
                assert!(rewritten.contract.is_held_as_definitions());
                let expected = replacement.unwrap_or(&contracts_before[id]);
                assert!(
                    rewritten
                        .contract
                        .declares_the_same_as(expected, version_16),
                    "contract {}",
                    hex::encode(id)
                );
                assert_eq!(rewritten.contract.version(), expected.version());
                // The version stored beside the contract (key 2), which a version query
                // answers with, is the one of the contract stored
                assert_eq!(
                    drive
                        .fetch_contract_version(
                            id.as_slice().try_into().expect("expected a contract id"),
                            None,
                            version_16,
                        )
                        .expect("expected to read the contract's version"),
                    Some(expected.version()),
                    "contract {}",
                    hex::encode(id)
                );
            }

            // The root trees the block wrote to: the five the upgrade to 16 writes to (`Misc`
            // for the queue of time range windows), and the three the first block of any
            // epoch writes to (the epoch's pools, the balances its fees are paid out to, and
            // the signals for the next version). No identity, key, document of another
            // contract, withdrawal or shielded note changed
            assert_eq!(
                after.root.keys().collect::<Vec<_>>(),
                before.root.keys().collect::<Vec<_>>()
            );
            let changed: BTreeSet<u8> = before
                .root
                .iter()
                .filter(|(key, hash)| after.root.get(*key) != Some(*hash))
                .map(|(key, _)| key[0])
                .collect();
            assert_eq!(
                changed,
                BTreeSet::from([
                    RootTree::DataContractDocuments as u8,
                    RootTree::Votes as u8,
                    RootTree::AddressBalances as u8,
                    RootTree::NonUniquePublicKeyKeyHashesToIdentities as u8,
                    RootTree::Misc as u8,
                    RootTree::Pools as u8,
                    RootTree::Balances as u8,
                    RootTree::Versions as u8,
                ])
            );
            for (id, identity_before) in [fixture.owner_id, fixture.recipient_id]
                .into_iter()
                .zip(&identities_before)
            {
                let identity = drive
                    .fetch_full_identity(id.to_buffer(), None, version_16)
                    .expect("expected to fetch the identity")
                    .expect("expected the identity");
                assert_eq!(&identity, identity_before);
            }

            // A missing pool is an error even before any transition pays into it.
            assert_eq!(
                drive
                    .get_archive_fees_from_distribution_pool(None, version_16)
                    .unwrap(),
                0
            );

            // Protocol version 16 on the state of 15: the note operations are built from the
            // contract as state holds it now
            let mut operations = operations;
            for operation in operations.iter_mut() {
                let OperationType::Document(document_op) = &mut operation.op_type else {
                    continue;
                };
                let rewritten = drive
                    .fetch_contract(
                        document_op.contract.id().to_buffer(),
                        None,
                        None,
                        None,
                        version_16,
                    )
                    .value
                    .expect("expected to fetch the contract")
                    .expect("expected the contract")
                    .contract
                    .clone();
                document_op.document_type = rewritten
                    .document_type_for_name(document_op.document_type.name())
                    .expect("expected the document type")
                    .to_owned_document_type();
                document_op.contract = rewritten;
            }
            let identities_at_activation = outcome.identities.len();
            let (parameters, mut strategy) = continuation(&outcome, 10, operations);
            strategy.strategy.identity_inserts = IdentityInsertInfo {
                frequency: Frequency {
                    times_per_block_range: 1..2,
                    chance_per_block: None,
                },
                ..Default::default()
            };
            let outcome = continue_chain_for_strategy(
                outcome.abci_app,
                parameters,
                strategy,
                config.clone(),
                StrategyRandomness::SeedEntropy(8),
            )
            .await;
            let executed = assert_every_transition_succeeded(&outcome, "protocol version 16");
            // Each block creates a note, replaces a note and mints tokens, funds a platform
            // address and spends from one, and registers an identity; masternodes vote
            for (transition_type, at_least) in [
                (StateTransitionType::Batch, 30),
                (StateTransitionType::AddressFundingFromAssetLock, 10),
                // A block spends from an address only when one holds enough
                (StateTransitionType::AddressFundsTransfer, 5),
                (StateTransitionType::IdentityCreate, 10),
                (StateTransitionType::MasternodeVote, 1),
            ] {
                assert!(
                    executed
                        .get(&(transition_type as u8))
                        .copied()
                        .unwrap_or_default()
                        >= at_least,
                    "{transition_type:?}: {executed:?}"
                );
            }
            let at = committed(outcome.abci_app.platform);
            assert_eq!(
                (
                    at.epoch_index,
                    at.current_protocol_version,
                    at.next_epoch_protocol_version
                ),
                (2, 16, 16)
            );
            // Each of the ten blocks minted to the balance the activation kept
            let (token_id, recipient) = minted_token.expect("expected the token operation");
            assert_eq!(
                outcome
                    .abci_app
                    .platform
                    .drive
                    .fetch_identity_token_balance(token_id, recipient, None, version_16)
                    .expect("expected to fetch the token balance"),
                Some(minted + 10 * 1000)
            );
            let registered_at_16 = &outcome.identities[identities_at_activation..];
            assert_eq!(registered_at_16.len(), 10);
            for identity in registered_at_16 {
                let stored = outcome
                    .abci_app
                    .platform
                    .drive
                    .fetch_full_identity(identity.id().to_buffer(), None, version_16)
                    .expect("expected to fetch the identity")
                    .expect("expected an identity registered at protocol version 16");
                // The post-quantum type the chain gives the keys that sign at this version
                assert!(stored
                    .public_keys()
                    .values()
                    .any(|key| key.key_type() == KeyType::ML_DSA_65_HASH256));
            }

            assert!(outcome.archive_fees > 0);
            assert_eq!(
                outcome
                    .abci_app
                    .platform
                    .drive
                    .get_archive_fees_from_distribution_pool(None, version_16)
                    .unwrap(),
                outcome.archive_fees
            );
            // The first epoch's collections start paying proposers in the next epoch.
            let (parameters, strategy) = continuation(&outcome, 3 * BLOCKS_PER_EPOCH, vec![]);
            let outcome = continue_chain_for_strategy(
                outcome.abci_app,
                parameters,
                strategy,
                config.clone(),
                StrategyRandomness::SeedEntropy(9),
            )
            .await;
            let at = committed(outcome.abci_app.platform);
            assert_eq!(at.epoch_index, 5);
            let epochs: BTreeMap<u16, FinalizedEpochInfo> = outcome
                .abci_app
                .platform
                .drive
                .get_finalized_epoch_infos(2, true, 3, true, 2, None, version_16)
                .unwrap();
            assert_eq!(epochs[&2].total_distributed_archive_fees(), 0);
            let second = &epochs[&3];
            assert!(second.total_distributed_archive_fees() > 0);
            assert!(second.block_proposers().keys().any(|id| outcome
                .masternode_identity_balances
                .get(&id.to_buffer())
                .is_some_and(|balance| *balance > 0)));

            // A node restarted after the activation holds the same state
            let root = root_hash(&outcome.abci_app.platform.drive);
            let contract_ids: Vec<Vec<u8>> = before.contracts.keys().cloned().collect();
            (at, root, contract_ids)
        };
        let TempPlatform {
            platform: stopped,
            tempdir,
        } = platform;
        drop(stopped);
        let restarted = TempPlatform::open_with_tempdir(tempdir, config);
        assert_eq!(committed(&restarted.platform), at);
        assert_eq!(root_hash(&restarted.drive), root);
        assert!(restarted
            .state
            .load()
            .emergency_switch_statuses()
            .is_empty());
        for id in &contract_ids {
            assert!(restarted
                .drive
                .fetch_contract(
                    id.as_slice().try_into().expect("expected a contract id"),
                    None,
                    None,
                    None,
                    version_16,
                )
                .value
                .expect("expected to fetch the contract")
                .expect("expected the contract")
                .contract
                .is_held_as_definitions());
        }
    }
}
