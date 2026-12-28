//! Random values drawn in the next block (protocol version 17), across many blocks: documents
//! of types with a `sys.random.uniform` property are created block after block through the
//! mimic, which hands each block a stand-in for the seed of the last one when that one asked for
//! it, and has every block executed by its proposer and by a validator.

#[cfg(test)]
mod tests {
    use crate::execution::run_chain_for_strategy;
    use crate::strategy::{
        ChainExecutionOutcome, CoreHeightIncrease, NetworkStrategy, UpgradingInfo,
    };
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::dashcore::hashes::Hash;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::created_data_contract::CreatedDataContract;
    use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
    use dpp::data_contract::document_type::random_document::{
        CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
    };
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::data_contract::{DataContract, DataContractFactory};
    use dpp::document::{Document, DocumentV0Getters};
    use dpp::identifier::Identifier;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::{platform_value, Bytes32, Value};
    use dpp::prelude::IdentityNonce;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
    use dpp::state_transition::split_form::RawStateTransition;
    use dpp::state_transition::StateTransition;
    use dpp::version::mocks::v10_test::TEST_PROTOCOL_VERSION_10;
    use dpp::version::mocks::v8_test::TEST_PROTOCOL_VERSION_8;
    use dpp::version::PlatformVersion;
    use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
    use drive::query::DriveDocumentQuery;
    use drive_abci::abci::block_seed::stand_in::{
        set_last_block_seed, set_seeds_reach_blocks, take_seed_required,
    };
    use drive_abci::config::{ExecutionConfig, PlatformConfig, PlatformTestConfig};
    use drive_abci::mimic::{stand_in_seed, MimicExecuteBlockOptions, MimicExecuteBlockOutcome};
    use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
    use drive_abci::rpc::core::MockCoreRPCLike;
    use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use strategy_tests::frequency::Frequency;
    use strategy_tests::operations::{DocumentAction, DocumentOp, Operation, OperationType};
    use strategy_tests::{IdentityInsertInfo, StartAddresses, StartIdentities, Strategy};
    use tenderdash_abci::proto::abci::response_process_proposal::ProposalStatus;
    use tenderdash_abci::proto::abci::{
        RequestCheckTx, RequestInfo, RequestPrepareProposal, RequestProcessProposal,
        ResponseProcessProposal,
    };
    use tenderdash_abci::proto::google::protobuf::Timestamp;
    use tenderdash_abci::proto::types::PartSetHeader;
    use tenderdash_abci::proto::version::Consensus;
    use tenderdash_abci::Application;

    const BLOCK_SPACING_MS: u64 = 3000;

    /// A `card` whose `rarity` is drawn from 1 to 100 and indexed.
    fn card_schemas() -> Value {
        platform_value!({
            "card": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "maxLength": 32, "position": 0 },
                    "rarity": {
                        "type": "u8",
                        "minimum": 1,
                        "maximum": 100,
                        "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                        "position": 1
                    }
                },
                "indices": [{ "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] }],
                "required": ["name"],
                "additionalProperties": false
            }
        })
    }

    /// The contract of [`card_schemas`]. The strategy's random documents leave the rarity out,
    /// as a client does.
    fn card_contract() -> CreatedDataContract {
        contract_of(card_schemas())
    }

    fn contract_of(schemas: Value) -> CreatedDataContract {
        DataContractFactory::new(PlatformVersion::latest().protocol_version)
            .expect("expected a contract factory")
            .create_with_value_config(Identifier::default(), 1, schemas, None, None)
            .expect("expected the card contract")
    }

    /// Cards with three indexes over the same windows, which expire: two of them leave a card out
    /// while its rarity is missing, and all share the level of the rarity.
    fn windowed_card_schemas() -> Value {
        let mut schemas = card_schemas();
        let card = schemas.get_mut("card").expect("a map").expect("the card");
        let window = || platform_value!({ "on": "$createdAt", "range": 20, "step": 10, "ttl": 20 });
        card.insert(
            "indices".to_string(),
            platform_value!([
                {
                    "name": "byRarity",
                    "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
                    "timeRange": window(),
                    "skipIfAbsent": true
                },
                {
                    "name": "byRarityAndName",
                    "properties": [
                        { "$createdAt": "asc" }, { "rarity": "asc" }, { "name": "asc" }
                    ],
                    "skipIfAbsent": ["rarity"],
                    "timeRange": window()
                },
                {
                    "name": "byRarityAndOwner",
                    "properties": [
                        { "$createdAt": "asc" }, { "rarity": "asc" }, { "$ownerId": "asc" }
                    ],
                    "timeRange": window(),
                    "skipIfAbsent": true
                }
            ]),
        )
        .expect("a map");
        card.insert(
            "required".to_string(),
            platform_value!(["name", "$createdAt"]),
        )
        .expect("a map");
        schemas
    }

    fn card_op(contract: &DataContract, action: DocumentAction, frequency: Frequency) -> Operation {
        Operation {
            op_type: OperationType::Document(DocumentOp {
                contract: contract.clone(),
                action,
                document_type: contract
                    .document_type_for_name("card")
                    .expect("expected the card document type")
                    .to_owned_document_type(),
            }),
            frequency,
        }
    }

    /// Up to four creates a block, and, when `mixed`, replaces, transfers and deletes of stored
    /// cards beside them.
    fn strategy(mixed: bool) -> NetworkStrategy {
        strategy_with(card_contract(), mixed)
    }

    fn strategy_with(created_contract: CreatedDataContract, mixed: bool) -> NetworkStrategy {
        let contract = created_contract.data_contract();
        let sometimes = |chance: f64| Frequency {
            times_per_block_range: 1..2,
            chance_per_block: Some(chance),
        };
        let mut operations = vec![card_op(
            contract,
            DocumentAction::DocumentActionInsertRandom(
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
            ),
            Frequency {
                times_per_block_range: 1..5,
                chance_per_block: Some(0.8),
            },
        )];
        if mixed {
            operations.push(card_op(
                contract,
                DocumentAction::DocumentActionReplaceRandom,
                sometimes(0.6),
            ));
            operations.push(card_op(
                contract,
                DocumentAction::DocumentActionDelete,
                sometimes(0.4),
            ));
        }
        NetworkStrategy {
            strategy: Strategy {
                start_contracts: vec![(created_contract, None)],
                operations,
                start_identities: StartIdentities::default(),
                start_addresses: StartAddresses::default(),
                identity_inserts: IdentityInsertInfo {
                    frequency: Frequency {
                        times_per_block_range: 1..2,
                        chance_per_block: None,
                    },
                    ..Default::default()
                },
                identity_contract_nonce_gaps: None,
                signer: None,
            },
            total_hpmns: 24,
            extra_normal_mns: 0,
            validator_quorum_count: 6,
            chain_lock_quorum_count: 6,
            upgrading_info: None,
            proposer_strategy: Default::default(),
            rotate_quorums: false,
            failure_testing: None,
            query_testing: None,
            // Each transition's proof is verified against the state the block signs, where the
            // values it asked for are still pending
            verify_state_transition_results: true,
            independent_process_proposal_verification: true,
            sign_chain_locks: true,
            ..Default::default()
        }
    }

    /// Quorums of four members, so that the chain is handed over every few blocks, and epochs
    /// of twenty blocks.
    fn config() -> PlatformConfig {
        let mut config = PlatformConfig {
            execution: ExecutionConfig {
                verify_sum_trees: true,
                epoch_time_length_s: 60,
                ..Default::default()
            },
            block_spacing_ms: BLOCK_SPACING_MS,
            testing_configs: PlatformTestConfig::default_minimal_verifications(),
            ..Default::default()
        };
        config.validator_set.quorum_size = 4;
        config.chain_lock.quorum_size = 4;
        config
    }

    fn platform(config: &PlatformConfig) -> TempPlatform<MockCoreRPCLike> {
        TestPlatformBuilder::new()
            .with_config(config.clone())
            .with_latest_protocol_version()
            .build_with_mock_rpc()
    }

    fn stored_cards(outcome: &ChainExecutionOutcome) -> Vec<Document> {
        let platform_version = PlatformVersion::latest();
        let drive = &outcome.abci_app.platform.drive;
        // The runner derives the contract id at deployment
        let contract_id = outcome.strategy.strategy.start_contracts[0]
            .0
            .data_contract()
            .id();
        let contract = drive
            .fetch_contract(contract_id.to_buffer(), None, None, None, platform_version)
            .unwrap()
            .expect("expected to fetch the contract")
            .expect("expected the contract to exist");
        let query = DriveDocumentQuery::from_sql_expr(
            "select * from card limit 100",
            &contract.contract,
            None,
            platform_version,
        )
        .expect("expected a card query");
        drive
            .query_documents(query, None, false, None, None)
            .expect("expected to query the cards")
            .documents()
            .to_vec()
    }

    /// The heights whose blocks created cards, in the order of the chain.
    fn heights_creating_cards(outcome: &ChainExecutionOutcome) -> Vec<u64> {
        outcome
            .state_transition_results_per_block
            .iter()
            .filter(|(_, results)| {
                results.iter().any(|(state_transition, result)| {
                    let StateTransition::Batch(batch) = state_transition else {
                        return false;
                    };
                    result.code == 0
                        && matches!(
                            batch.first_transition(),
                            Some(BatchedTransitionRef::Document(DocumentTransition::Create(
                                _
                            )))
                        )
                })
            })
            .map(|(height, _)| *height)
            .collect()
    }

    /// The heights whose blocks announced a validator set after the first one, by whether it is
    /// another quorum's.
    fn heights_announcing(outcome: &ChainExecutionOutcome) -> (Vec<u64>, Vec<u64>) {
        let mut current = None;
        let (mut handing_over, mut same_quorum) = (vec![], vec![]);
        for (height, update) in &outcome.validator_set_updates {
            match &current {
                Some(quorum_hash) if *quorum_hash == update.quorum_hash => {
                    same_quorum.push(*height)
                }
                Some(_) => handing_over.push(*height),
                None => {}
            }
            current = Some(update.quorum_hash.clone());
        }
        (handing_over, same_quorum)
    }

    /// Every card but those of the last block holds a rarity of its range.
    fn assert_all_but_the_last_blocks_cards_are_drawn(outcome: &ChainExecutionOutcome) {
        let contract = outcome.strategy.strategy.start_contracts[0]
            .0
            .data_contract();
        let card = contract
            .document_type_for_name("card")
            .expect("expected the card document type");
        let last_height = outcome
            .abci_app
            .platform
            .state
            .load()
            .last_committed_block_height();
        let created_last = heights_creating_cards(outcome).last() == Some(&last_height);
        let (pending, drawn): (Vec<Document>, Vec<Document>) =
            stored_cards(outcome).into_iter().partition(|document| {
                !card
                    .pending_random_properties(document.properties())
                    .is_empty()
            });
        assert_eq!(pending.is_empty(), !created_last, "{pending:?}");

        let rarities: Vec<i128> = drawn
            .iter()
            .filter_map(|document| document.get("rarity")?.to_integer().ok())
            .collect();
        assert_eq!(rarities.len(), drawn.len());
        assert!(rarities.len() >= 8, "{} cards", rarities.len());
        assert!(rarities.iter().all(|rarity| (1..=100).contains(rarity)));
        assert!(rarities.iter().any(|rarity| *rarity != rarities[0]));
    }

    /// Creates, replaces and deletes across dozens of quorum changes and an epoch change. A
    /// block that hands the chain over creates no card, every other one may, and the values are
    /// drawn whatever happened to a card in its block.
    #[tokio::test]
    async fn should_draw_the_values_of_each_block_in_the_next_one_across_quorum_changes() {
        let config = config();
        let mut platform = platform(&config);
        let outcome = run_chain_for_strategy(
            &mut platform,
            40,
            strategy(true),
            config,
            15,
            &mut None,
            &mut None,
        )
        .await;

        assert!(outcome.end_epoch_index > 0, "the chain changed epochs");
        let creating = heights_creating_cards(&outcome);
        let (handing_over, _) = heights_announcing(&outcome);
        assert!(creating.len() >= 10, "{creating:?}");
        assert!(handing_over.len() >= 6, "{handing_over:?}");
        assert!(
            creating.iter().all(|height| !handing_over.contains(height)),
            "a block that hands the chain over asks for nothing: {creating:?} {handing_over:?}"
        );
        assert_all_but_the_last_blocks_cards_are_drawn(&outcome);
    }

    /// Indexes that share a window see each other's operations when a card is drawn, replaced and
    /// deleted, and the windows expire while the chain goes on.
    #[tokio::test]
    async fn should_draw_cards_of_indexes_that_share_expiring_windows() {
        let config = config();
        let mut platform = platform(&config);
        let outcome = run_chain_for_strategy(
            &mut platform,
            40,
            strategy_with(contract_of(windowed_card_schemas()), true),
            config,
            15,
            &mut None,
            &mut None,
        )
        .await;
        assert!(heights_creating_cards(&outcome).len() >= 10);
        assert_all_but_the_last_blocks_cards_are_drawn(&outcome);
    }

    /// Bans, revivals and address changes make a block announce the validator set of the quorum
    /// that goes on. Such a block takes random requests like any other.
    #[tokio::test]
    async fn should_draw_across_bans_revivals_and_address_changes_of_the_quorum() {
        let config = config();
        let mut platform = platform(&config);
        let often = Frequency {
            times_per_block_range: 1..4,
            chance_per_block: Some(0.7),
        };
        let mut strategy = strategy(false);
        strategy.core_height_increase = CoreHeightIncrease::RandomCoreHeightIncrease(Frequency {
            times_per_block_range: 1..2,
            chance_per_block: Some(0.8),
        });
        strategy.proposer_strategy.banned_hpmns = often.clone();
        strategy.proposer_strategy.unbanned_hpmns = often.clone();
        strategy.proposer_strategy.changed_ip_hpmns = often;
        let outcome = run_chain_for_strategy(
            &mut platform,
            40,
            strategy,
            config,
            16,
            &mut None,
            &mut None,
        )
        .await;

        let creating = heights_creating_cards(&outcome);
        let (handing_over, same_quorum) = heights_announcing(&outcome);
        assert!(
            creating.iter().any(|height| same_quorum.contains(height)),
            "a block changing members of its quorum creates cards: {creating:?} {same_quorum:?}"
        );
        assert!(
            creating.iter().all(|height| !handing_over.contains(height)),
            "{creating:?} {handing_over:?}"
        );
        assert_all_but_the_last_blocks_cards_are_drawn(&outcome);
    }

    /// The block after `outcome` as another validator proposes it at `round`, without
    /// transactions.
    fn next_block(outcome: &ChainExecutionOutcome, round: i32) -> RequestProcessProposal {
        let state = outcome.abci_app.platform.state.load();
        let time_ms = outcome.end_time_ms + BLOCK_SPACING_MS;
        let version = PlatformVersion::latest().protocol_version as u64;
        RequestProcessProposal {
            txs: vec![],
            proposed_last_commit: None,
            misbehavior: vec![],
            hash: vec![round as u8 + 1; 32],
            height: state.last_committed_block_height() as i64 + 1,
            time: Some(Timestamp {
                seconds: (time_ms / 1000) as i64,
                nanos: ((time_ms % 1000) * 1_000_000) as i32,
            }),
            next_validators_hash: vec![0; 32],
            round,
            core_chain_locked_height: state.last_committed_core_height(),
            core_chain_lock_update: None,
            proposer_pro_tx_hash: outcome.proposers[0].pro_tx_hash().to_byte_array().to_vec(),
            proposed_app_version: version,
            version: Some(Consensus {
                block: 0,
                app: version,
            }),
            quorum_hash: outcome
                .current_quorum()
                .quorum_hash
                .to_byte_array()
                .to_vec(),
            witnesses: vec![],
            witnesses_omitted: false,
            witness_part_set_header: None,
        }
    }

    fn preparing(block: &RequestProcessProposal) -> RequestPrepareProposal {
        RequestPrepareProposal {
            max_tx_bytes: 40_000,
            txs: vec![],
            local_last_commit: None,
            misbehavior: vec![],
            height: block.height,
            time: block.time,
            next_validators_hash: block.next_validators_hash.clone(),
            round: block.round,
            core_chain_locked_height: block.core_chain_locked_height,
            proposer_pro_tx_hash: block.proposer_pro_tx_hash.clone(),
            proposed_app_version: block.proposed_app_version,
            version: Some(Consensus { block: 0, app: 0 }),
            quorum_hash: block.quorum_hash.clone(),
            witnesses: vec![],
            max_witness_bytes: 0,
        }
    }

    fn info() -> RequestInfo {
        RequestInfo {
            version: String::new(),
            block_version: 0,
            p2p_version: 0,
            abci_version: tenderdash_abci::proto::ABCI_VERSION.to_string(),
        }
    }

    /// The block after one that asked for random values: refused without the seed, and executed
    /// to the same state in every round, by its proposer and by a validator, with it.
    #[tokio::test]
    async fn should_hold_the_next_block_to_the_seed_the_last_one_asked_for() {
        let config = config();
        let mut platform = platform(&config);
        // A chain whose last block created cards
        let outcome = run_chain_for_strategy(
            &mut platform,
            11,
            strategy(false),
            config,
            17,
            &mut None,
            &mut None,
        )
        .await;
        let app = &outcome.abci_app;
        let height = app.platform.state.load().last_committed_block_height();
        assert_eq!(
            heights_creating_cards(&outcome).last(),
            Some(&height),
            "the last block asks for random values: pick another chain seed"
        );

        take_seed_required();
        app.info(info()).expect("the handshake reports");
        assert_eq!(take_seed_required(), Some(true));

        let seed = stand_in_seed(height);
        let process = |round: i32, seed: Option<[u8; 96]>| -> ResponseProcessProposal {
            set_last_block_seed(height + 1, seed);
            app.process_proposal(next_block(&outcome, round))
                .expect("a proposal is judged")
        };
        let accepted =
            |response: &ResponseProcessProposal| response.status == ProposalStatus::Accept as i32;

        assert!(!accepted(&process(0, None)), "the seed is missing");
        let first = process(1, Some(seed));
        assert!(accepted(&first));
        assert_eq!(take_seed_required(), Some(false));
        // A round that failed leaves nothing behind for the next one
        assert!(!accepted(&process(2, None)));
        let second = process(3, Some(seed));
        assert!(accepted(&second));
        assert_eq!(second.app_hash, first.app_hash);
        // Drive does not verify the seed: another one draws other values
        let other = process(4, Some([9; 96]));
        assert!(accepted(&other));
        assert_ne!(other.app_hash, first.app_hash);

        // The proposer reaches the validator's state, and answers its own block from its result
        // only when that block carries the seed it prepared with
        set_last_block_seed(height + 1, None);
        app.prepare_proposal(preparing(&next_block(&outcome, 5)))
            .expect_err("a block cannot be prepared without the seed");
        set_last_block_seed(height + 1, Some(seed));
        let prepared = app
            .prepare_proposal(preparing(&next_block(&outcome, 6)))
            .expect("the block is prepared");
        assert_eq!(prepared.app_hash, first.app_hash);
        let own = process(6, Some(seed));
        assert!(accepted(&own));
        assert_eq!(own.app_hash, first.app_hash);
        app.prepare_proposal(preparing(&next_block(&outcome, 7)))
            .expect("the block is prepared");
        let with_another_seed = process(7, Some([9; 96]));
        assert!(accepted(&with_another_seed));
        assert_eq!(with_another_seed.app_hash, other.app_hash);
        set_last_block_seed(height + 1, None);
    }

    /// The contract of the cards with a further property, and the transition of its owner that
    /// updates it.
    async fn card_update(outcome: &ChainExecutionOutcome<'_>) -> (DataContract, StateTransition) {
        let platform_version = PlatformVersion::latest();
        let app = &outcome.abci_app;
        let contract_id = outcome.strategy.strategy.start_contracts[0]
            .0
            .data_contract()
            .id();
        let mut contract = app
            .platform
            .drive
            .fetch_contract(contract_id.to_buffer(), None, None, None, platform_version)
            .unwrap()
            .expect("expected to fetch the contract")
            .expect("expected the contract to exist")
            .contract
            .clone();
        let mut card = card_schemas()
            .get("card")
            .expect("expected a map")
            .expect("expected the card schema")
            .clone();
        card.set_value_at_full_path(
            "properties.extra",
            platform_value!({ "type": "string", "maxLength": 8, "position": 2 }),
        )
        .expect("expected to add a property");
        contract
            .set_document_schema("card", card, true, &mut Vec::new(), platform_version)
            .expect("expected to update the card document type");
        contract.increment_version();
        let owner = outcome
            .identities
            .iter()
            .find(|identity| identity.id() == contract.owner_id())
            .expect("expected the owner of the contract");
        let key = owner
            .get_first_public_key_matching(
                Purpose::AUTHENTICATION,
                [SecurityLevel::CRITICAL].into(),
                KeyType::all_key_types().into(),
                false,
            )
            .expect("expected a key to sign with");
        let nonce = outcome
            .identity_contract_nonce_counter
            .get(&(owner.id(), contract_id))
            .copied()
            .unwrap_or_default()
            + 1;
        let transition = DataContractUpdateTransition::new_from_data_contract(
            contract.clone(),
            &owner.clone().into_partial_identity_info(),
            key.id(),
            nonce,
            0,
            &outcome.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the contract update transition");
        (contract, transition)
    }

    /// A block may update a contract and create a card under the new version. The next one draws
    /// it with the contract as that block left it, whether a node still holds it or reads it.
    #[tokio::test]
    async fn should_draw_with_the_contract_the_last_block_updated() {
        let config = config();
        let mut platform = platform(&config);
        let outcome = run_chain_for_strategy(
            &mut platform,
            12,
            strategy(false),
            config,
            17,
            &mut None,
            &mut None,
        )
        .await;
        let (contract, update) = card_update(&outcome).await;
        let (identity, _) = card_owner(&outcome);
        let used = outcome
            .identity_contract_nonce_counter
            .get(&(identity.id(), contract.id()))
            .copied()
            .unwrap_or_default();
        let after_the_update = u64::from(identity.id() == contract.owner_id());
        let create = card_creation(&outcome, &contract, used + 1 + after_the_update).await;
        let asking = run_block(&outcome, 1, outcome.end_epoch_index, vec![update, create]);
        assert_eq!(
            asking.state_transaction_results.len(),
            2,
            "the block takes a random create: pick another chain length"
        );
        assert!(asking
            .state_transaction_results
            .iter()
            .all(|(_, result)| result.code == 0));
        assert!(asking.seed_required);

        let app = &outcome.abci_app;
        let height = app.platform.state.load().last_committed_block_height();
        let draw = |round: i32| {
            set_last_block_seed(height + 1, Some(stand_in_seed(height)));
            let response = app
                .process_proposal(next_block(&outcome, round))
                .expect("a proposal is judged");
            assert_eq!(response.status, ProposalStatus::Accept as i32);
            response.app_hash
        };
        let held = draw(0);
        app.platform.drive.cache.data_contracts.clear();
        assert_eq!(draw(1), held);
        set_last_block_seed(height + 1, None);
    }

    /// A round of the drawing block that updated the contract of the drawn documents, and
    /// failed, changes nothing for the rounds after it.
    #[tokio::test]
    async fn should_draw_the_same_after_a_failed_round_that_updated_the_contract() {
        let platform_version = PlatformVersion::latest();
        let config = config();
        let mut platform = platform(&config);
        let outcome = run_chain_for_strategy(
            &mut platform,
            11,
            strategy(false),
            config,
            17,
            &mut None,
            &mut None,
        )
        .await;
        let app = &outcome.abci_app;
        let height = app.platform.state.load().last_committed_block_height();
        assert_eq!(
            heights_creating_cards(&outcome).last(),
            Some(&height),
            "the last block asks for random values: pick another chain seed"
        );

        let (_, update) = card_update(&outcome).await;
        let update = update
            .serialize_to_bytes()
            .expect("expected to serialize the transition");

        set_last_block_seed(height + 1, Some(stand_in_seed(height)));
        let process = |round: i32, txs: Vec<Vec<u8>>| {
            let block = RequestProcessProposal {
                txs,
                ..next_block(&outcome, round)
            };
            let response = app.process_proposal(block).expect("a proposal is judged");
            assert_eq!(response.status, ProposalStatus::Accept as i32);
            assert!(response.tx_results.iter().all(|result| result.code == 0));
            response.app_hash
        };
        let without = process(0, vec![]);
        let with_the_update = process(1, vec![update.clone()]);
        assert_ne!(with_the_update, without);
        assert_eq!(process(2, vec![]), without);
        assert_eq!(process(3, vec![update]), with_the_update);
        set_last_block_seed(height + 1, None);
    }

    /// A block carrying a seed nothing waits for is refused.
    #[tokio::test]
    async fn should_refuse_a_seed_nothing_waits_for() {
        let config = config();
        let mut platform = platform(&config);
        let mut quiet = strategy(false);
        quiet.strategy.operations.clear();
        let outcome =
            run_chain_for_strategy(&mut platform, 3, quiet, config, 18, &mut None, &mut None).await;
        let app = &outcome.abci_app;
        let height = app.platform.state.load().last_committed_block_height();

        take_seed_required();
        app.info(info()).expect("the handshake reports");
        assert_eq!(take_seed_required(), Some(false));

        for (round, seed, status) in [
            (0, Some(stand_in_seed(height)), ProposalStatus::Reject),
            (1, None, ProposalStatus::Accept),
        ] {
            set_last_block_seed(height + 1, seed);
            let response = app
                .process_proposal(next_block(&outcome, round))
                .expect("a proposal is judged");
            assert_eq!(response.status, status as i32, "round {round}");
        }
    }

    /// A chain that changes to `protocol_version` with the first block of epoch 2, and whose
    /// last block before that creates cards, after `block_count` blocks.
    async fn chain_changing_to(
        platform: &mut TempPlatform<MockCoreRPCLike>,
        protocol_version: u32,
        block_count: u64,
    ) -> ChainExecutionOutcome<'_> {
        let config = platform.config.clone();
        let mut strategy = strategy(false);
        strategy.strategy.operations[0].frequency.chance_per_block = None;
        // Every evonode proposes, and so votes, in every epoch
        strategy.total_hpmns = 4;
        strategy.upgrading_info = Some(UpgradingInfo {
            current_protocol_version: PlatformVersion::latest().protocol_version,
            proposed_protocol_versions_with_weight: vec![(protocol_version, 1)],
            upgrade_three_quarters_life: 0.0,
        });
        // Epoch 1 tallies the signals of epoch 0, and epoch 2 starts at the new version
        run_chain_for_strategy(
            platform,
            block_count,
            strategy,
            config,
            19,
            &mut None,
            &mut None,
        )
        .await
    }

    /// Three blocks a quorum: the last block before epoch 2 hands nothing over.
    fn config_of_quorums_of_three() -> PlatformConfig {
        let mut config = config();
        config.validator_set.quorum_size = 3;
        config
    }

    /// The block that asks for random values is the last one of its protocol version: the next
    /// one draws them as that version does, before it changes to its own.
    #[tokio::test]
    async fn should_draw_the_values_of_the_last_block_before_a_protocol_change() {
        let mut platform = platform(&config_of_quorums_of_three());
        let outcome = chain_changing_to(
            &mut platform,
            TEST_PROTOCOL_VERSION_8,
            BLOCKS_BEFORE_EPOCH_2 + 1,
        )
        .await;

        let state = outcome.abci_app.platform.state.load();
        let upgrade = state.last_committed_block_height();
        assert_eq!(
            state.current_protocol_version_in_consensus(),
            TEST_PROTOCOL_VERSION_8
        );
        assert_eq!(
            upgrade,
            BLOCKS_BEFORE_EPOCH_2 + 1,
            "the last block is the first of its version"
        );
        assert!(
            heights_creating_cards(&outcome).contains(&(upgrade - 1)),
            "the block before asks for random values: pick another chain seed"
        );
        assert_all_but_the_last_blocks_cards_are_drawn(&outcome);
    }

    /// The events of a protocol change may rewrite what the draw reads, so they come after it.
    /// Those of this version always fail: a block without the seed is refused for that all the
    /// same, and only the one that gets past its draw meets them.
    #[tokio::test]
    async fn should_draw_before_the_events_of_a_protocol_change() {
        let mut platform = platform(&config_of_quorums_of_three());
        let outcome = chain_changing_to(
            &mut platform,
            TEST_PROTOCOL_VERSION_10,
            BLOCKS_BEFORE_EPOCH_2,
        )
        .await;
        let app = &outcome.abci_app;
        let height = {
            let state = app.platform.state.load();
            assert_eq!(
                state.next_epoch_protocol_version(),
                TEST_PROTOCOL_VERSION_10
            );
            state.last_committed_block_height()
        };
        assert_eq!(
            heights_creating_cards(&outcome).last(),
            Some(&height),
            "the last block asks for random values: pick another chain seed"
        );

        set_last_block_seed(height + 1, None);
        let without_the_seed = app
            .process_proposal(next_block(&outcome, 0))
            .expect("the draw refuses the block before its events run");
        assert_eq!(
            without_the_seed.status,
            ProposalStatus::Reject as i32,
            "the seed is missing"
        );
        set_last_block_seed(height + 1, Some(stand_in_seed(height)));
        let failure = app
            .process_proposal(next_block(&outcome, 1))
            .expect_err("the events of the version fail");
        assert!(
            failure
                .error
                .contains("perform_events_on_first_block_of_protocol_change"),
            "{}",
            failure.error
        );
        set_last_block_seed(height + 1, None);
    }

    /// With blocks three seconds apart, the genesis block at the start of epoch 0, and epochs
    /// of a minute.
    const BLOCKS_BEFORE_EPOCH_2: u64 = 40;

    /// A quiet chain at protocol version 16, whose next block switches to 17. One quorum, so no
    /// block hands the chain over.
    async fn chain_before_activation(
        platform: &mut TempPlatform<MockCoreRPCLike>,
    ) -> ChainExecutionOutcome<'_> {
        let config = platform.config.clone();
        let mut quiet = strategy(false);
        quiet.strategy.operations.clear();
        quiet.strategy.start_contracts.clear();
        quiet.validator_quorum_count = 1;
        // Every evonode proposes, and so votes, in every epoch
        quiet.total_hpmns = 4;
        quiet.upgrading_info = Some(UpgradingInfo {
            current_protocol_version: 16,
            proposed_protocol_versions_with_weight: vec![(17, 1)],
            upgrade_three_quarters_life: 0.0,
        });
        let outcome = run_chain_for_strategy(
            platform,
            BLOCKS_BEFORE_EPOCH_2,
            quiet,
            config,
            20,
            &mut None,
            &mut None,
        )
        .await;
        {
            let state = outcome.abci_app.platform.state.load();
            assert_eq!(state.current_protocol_version_in_consensus(), 16);
            assert_eq!(state.next_epoch_protocol_version(), 17);
        }
        outcome
    }

    fn platform_at_16() -> TempPlatform<MockCoreRPCLike> {
        let mut config = config();
        config.abci.proposer_tx_processing_time_limit = None;
        TestPlatformBuilder::new()
            .with_config(config)
            .with_initial_protocol_version(16)
            .build_with_mock_rpc()
    }

    /// The card contract of the first identity of `outcome`, with the transitions that register
    /// it and create a card.
    async fn card_transitions(
        outcome: &ChainExecutionOutcome<'_>,
    ) -> (DataContract, StateTransition, StateTransition) {
        let platform_version = PlatformVersion::latest();
        let (identity, key) = card_owner(outcome);
        let identity_nonce = outcome
            .identity_nonce_counter
            .get(&identity.id())
            .copied()
            .unwrap_or_default()
            + 1;
        let contract = DataContractFactory::new(17)
            .expect("expected a contract factory")
            .create_with_value_config(identity.id(), identity_nonce, card_schemas(), None, None)
            .expect("expected the card contract")
            .data_contract_owned();
        let register = DataContractCreateTransition::new_from_data_contract(
            contract.clone(),
            identity_nonce,
            &identity.clone().into_partial_identity_info(),
            key.id(),
            &outcome.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the contract create transition");
        // Registering the contract takes its owner's first nonce for it
        let create = card_creation(outcome, &contract, 2).await;
        (contract, register, create)
    }

    /// The first identity of `outcome`, with the key it signs with.
    fn card_owner<'a>(outcome: &'a ChainExecutionOutcome) -> (&'a Identity, &'a IdentityPublicKey) {
        let identity = outcome.identities.first().expect("expected an identity");
        let key = identity
            .get_first_public_key_matching(
                Purpose::AUTHENTICATION,
                [SecurityLevel::CRITICAL].into(),
                KeyType::all_key_types().into(),
                false,
            )
            .expect("expected a key to sign with");
        (identity, key)
    }

    /// The transition with which the owner of `contract` creates a card.
    async fn card_creation(
        outcome: &ChainExecutionOutcome<'_>,
        contract: &DataContract,
        contract_nonce: IdentityNonce,
    ) -> StateTransition {
        let platform_version = PlatformVersion::latest();
        let (identity, key) = card_owner(outcome);
        let card = contract
            .document_type_for_name("card")
            .expect("expected the card document type");
        let mut rng = StdRng::seed_from_u64(15 + contract_nonce);
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = card
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::DoNotFillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random card");
        document
            .set_id_for_creation(card, &entropy.0, contract_nonce, platform_version)
            .expect("expected to set the card id");
        BatchTransition::new_document_creation_transition_from_document(
            document,
            card,
            entropy.0,
            key,
            contract_nonce,
            0,
            None,
            &outcome.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the create transition")
    }

    /// Has the chain of `outcome` propose and validate its next block, `offset` blocks after its
    /// end, in epoch `epoch`.
    fn run_block(
        outcome: &ChainExecutionOutcome,
        offset: u64,
        epoch: u16,
        transitions: Vec<StateTransition>,
    ) -> MimicExecuteBlockOutcome {
        let app = &outcome.abci_app;
        let state = app.platform.state.load();
        let block_info = BlockInfo {
            time_ms: outcome.end_time_ms + offset * BLOCK_SPACING_MS,
            height: state.last_committed_block_height() + 1,
            core_height: state.last_committed_core_height(),
            epoch: Epoch::new(epoch).expect("expected an epoch"),
        };
        drop(state);
        app.mimic_execute_block(
            outcome.proposers[0].pro_tx_hash().to_byte_array(),
            outcome.current_quorum(),
            17,
            block_info,
            0,
            &[],
            false,
            transitions,
            MimicExecuteBlockOptions {
                dont_finalize_block: false,
                rounds_before_finalization: None,
                max_tx_bytes_per_block: 100_000,
                independent_process_proposal_verification: true,
            },
        )
        .expect("expected the block to execute")
    }

    /// Protocol version 17 activates at block u, which still runs under the Tenderdash consensus
    /// parameters of 16: it registers a contract with a random property, and leaves a create of
    /// one of its documents for later. Block u + 1 takes it, and u + 2 carries the first seed.
    #[tokio::test]
    async fn should_take_the_first_random_request_in_the_block_after_the_activation() {
        let platform_version = PlatformVersion::latest();
        let mut platform = platform_at_16();
        let outcome = chain_before_activation(&mut platform).await;
        let (contract, register, create) = card_transitions(&outcome).await;
        let app = &outcome.abci_app;
        let rarity = || {
            let query = DriveDocumentQuery::from_sql_expr(
                "select * from card",
                &contract,
                None,
                platform_version,
            )
            .expect("expected a card query");
            let cards = app
                .platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected to query the cards")
                .documents_owned();
            cards.first().map(|card| {
                card.get("rarity")
                    .and_then(|rarity| rarity.to_integer::<u8>().ok())
            })
        };

        let activation = run_block(&outcome, 1, 2, vec![register, create.clone()]);
        assert_eq!(activation.app_version, 17);
        // Selecting the consensus version whose blocks carry seeds is left to the change that
        // connects their fields (`abci::block_seed`)
        assert_eq!(activation.consensus_param_updates, None);
        assert_eq!(
            activation.state_transaction_results.len(),
            1,
            "the create waits for the next block"
        );
        assert!(!activation.seed_required);
        assert_eq!(rarity(), None);

        let first_request = run_block(&outcome, 2, 2, vec![create]);
        assert_eq!(first_request.state_transaction_results.len(), 1);
        assert!(first_request.seed_required);
        assert_eq!(rarity(), Some(None), "the card waits for its draw");

        let first_draw = run_block(&outcome, 3, 2, vec![]);
        assert!(!first_draw.seed_required);
        let drawn = rarity().flatten().expect("the card is drawn");
        assert!((1..=100).contains(&drawn));
    }

    /// Tenderdash may ask again about a block with witnesses it has a verdict on. The answer
    /// kept from the first time says whether the block asks for a seed, and is only given for
    /// the seed the block carries.
    #[tokio::test]
    async fn should_answer_a_repeated_split_proposal_for_the_seed_it_carries() {
        let mut platform = platform_at_16();
        let outcome = chain_before_activation(&mut platform).await;
        let (contract, register, create) = card_transitions(&outcome).await;
        let (_, key) = card_owner(&outcome);
        run_block(&outcome, 1, 2, vec![register]);

        let app = &outcome.abci_app;
        let height = app.platform.state.load().last_committed_block_height();
        let split_proposal = async |blocks_after_end: u64, mut create: StateTransition| {
            create
                .sign_external_split(
                    key,
                    &outcome.signer,
                    Some(|_, _| Ok(SecurityLevel::CRITICAL)),
                    Default::default(),
                    PlatformVersion::latest(),
                )
                .await
                .expect("expected to sign the split form");
            let pair =
                RawStateTransition::split(&create, Some(key.key_type()), PlatformVersion::latest())
                    .expect("expected the split form");
            let time_ms = outcome.end_time_ms + blocks_after_end * BLOCK_SPACING_MS;
            RequestProcessProposal {
                txs: vec![pair.transaction],
                witnesses: vec![pair.witness.expect("expected a witness")],
                witness_part_set_header: Some(PartSetHeader {
                    total: 1,
                    hash: vec![1; 32],
                }),
                time: Some(Timestamp {
                    seconds: (time_ms / 1000) as i64,
                    nanos: ((time_ms % 1000) * 1_000_000) as i32,
                }),
                ..next_block(&outcome, 0)
            }
        };
        let process = |proposal: &RequestProcessProposal| {
            take_seed_required();
            let response = app
                .process_proposal(proposal.clone())
                .expect("a proposal is judged");
            assert_eq!(response.status, ProposalStatus::Accept as i32);
            assert_eq!(response.tx_results[0].code, 0);
            assert_eq!(
                take_seed_required(),
                Some(true),
                "the block asks for a seed, the first time and when asked again"
            );
            response
        };

        let first_request = split_proposal(2, create.clone()).await;
        assert_eq!(process(&first_request), process(&first_request));
        // The mimic takes an open transaction for the one of the genesis block
        app.block_execution_context.write().unwrap().take();
        app.transaction.write().unwrap().take();
        run_block(&outcome, 2, 2, vec![create]);

        let drawing = split_proposal(3, card_creation(&outcome, &contract, 3).await).await;
        set_last_block_seed(height + 2, Some([7; 96]));
        let drawn = process(&drawing);
        assert_eq!(process(&drawing), drawn);
        set_last_block_seed(height + 2, Some([9; 96]));
        assert_ne!(process(&drawing).app_hash, drawn.app_hash);
        set_last_block_seed(height + 2, None);
    }

    /// Has this thread behave as a build without the seed fields until it is dropped.
    struct WithoutSeeds;

    impl WithoutSeeds {
        fn new() -> Self {
            set_seeds_reach_blocks(false);
            WithoutSeeds
        }
    }

    impl Drop for WithoutSeeds {
        fn drop(&mut self) {
            set_seeds_reach_blocks(true);
        }
    }

    /// A build whose blocks get no seeds takes the contract with a random property and none of
    /// its documents: check tx refuses the create, a proposer leaves it out, a validator refuses
    /// a block with it, and the chain goes on.
    async fn assert_takes_no_random_create(outcome: &ChainExecutionOutcome<'_>, epoch: u16) {
        let (_, register, create) = card_transitions(outcome).await;
        let app = &outcome.abci_app;
        let mut time_of_block = 0;
        let mut block = |transitions| {
            time_of_block += 1;
            run_block(outcome, time_of_block, epoch, transitions)
        };
        let registration = block(vec![register, create.clone()]);
        assert_eq!(registration.app_version, 17);
        assert_eq!(registration.state_transaction_results.len(), 1);
        for _ in 0..2 {
            let proposal = block(vec![create.clone()]);
            assert_eq!(proposal.state_transaction_results.len(), 0);
            assert!(!proposal.seed_required);
        }

        let transaction = create.serialize_to_bytes().expect("expected bytes");
        let checked = app
            .check_tx(RequestCheckTx {
                tx: transaction.clone(),
                r#type: 0,
                ..Default::default()
            })
            .expect("check tx answers");
        assert_ne!(checked.code, 0, "check tx refuses the create");

        // The block passes without the create alone
        let time_ms = outcome.end_time_ms + 4 * BLOCK_SPACING_MS;
        for (round, txs, status) in [
            (0, vec![], ProposalStatus::Accept),
            (1, vec![transaction], ProposalStatus::Reject),
        ] {
            let proposal = RequestProcessProposal {
                txs,
                time: Some(Timestamp {
                    seconds: (time_ms / 1000) as i64,
                    nanos: ((time_ms % 1000) * 1_000_000) as i32,
                }),
                ..next_block(outcome, round)
            };
            let response = app
                .process_proposal(proposal)
                .expect("a proposal is judged");
            assert_eq!(response.status, status as i32, "round {round}");
        }
        block(vec![]);
    }

    #[tokio::test]
    async fn should_take_no_random_create_after_the_activation_without_seeds() {
        let _without_seeds = WithoutSeeds::new();
        let mut platform = platform_at_16();
        let outcome = chain_before_activation(&mut platform).await;
        assert_takes_no_random_create(&outcome, 2).await;
    }

    #[tokio::test]
    async fn should_take_no_random_create_on_a_chain_born_at_17_without_seeds() {
        let _without_seeds = WithoutSeeds::new();
        let mut platform = platform(&config());
        let mut quiet = strategy(false);
        quiet.strategy.operations.clear();
        quiet.strategy.start_contracts.clear();
        quiet.validator_quorum_count = 1;
        let config = platform.config.clone();
        let outcome =
            run_chain_for_strategy(&mut platform, 5, quiet, config, 21, &mut None, &mut None).await;
        assert_takes_no_random_create(&outcome, 0).await;
    }
}
