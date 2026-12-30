//! End-to-end coverage for `generatedFrom` with `sys.random.uniform` (protocol version 17): an
//! integer property a document is created without, which the platform draws in the next block
//! from the block's random seed (`Drive::draw_random_document_properties`). A client leaves
//! the property out and takes the drawn value from the proof of its own transition; one that
//! sends a value is refused, and a replace keeps the drawn value, or keeps waiting for it. A
//! block takes creates of such documents up to a limit of draw work, and none when the next
//! block could not carry its seed: a proposer leaves the others for later without executing
//! them, and a validator refuses a block holding one.

use super::*;

mod generated_from_random_tests {
    use super::*;
    use crate::execution::check_tx::{CheckTxInput, CheckTxLevel, CheckTxResult};
    use crate::execution::engine::consensus_params_update::activation_consensus_params;
    use crate::execution::engine::order_rules::tests::{check, first_of, picks};
    use crate::execution::validation::state_transition::tests::setup_identity_without_adding_it;
    use crate::platform_types::block_proposal::{BlockTransactions, NextTransaction, OrderedRun};
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
    use crate::platform_types::state_transitions_processing_result::{
        NotExecutedReason, StateTransitionsProcessingResult,
    };
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::document::RandomDrawWorkExceededError;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::dashcore::hashes::Hash;
    use dpp::dashcore::{BlockHash, ChainLock, QuorumHash};
    use dpp::dashcore_rpc::Error as CoreRpcError;
    use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::document::{Document, DocumentV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, SecurityLevel};
    use dpp::platform_value::platform_value;
    use dpp::prelude::{DataContract, Identifier, IdentityNonce, UserFeeIncrease};
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::batched_transition::{
        BatchedTransitionMutRef, BatchedTransitionRef,
    };
    use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
    use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
    use dpp::state_transition::batch_transition::BatchTransitionV1;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::proof_result::{EntryState, StateTransitionProofResult, StateValue};
    use dpp::state_transition::split_form::RawStateTransition;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use drive::drive::document::draw_random_document_properties::RandomDocumentRequest;
    use drive::drive::system::block_schedule::{BlockRulesV0, BlockSchedule, BlockScheduleV0};
    use drive::drive::system::pending_random_requests::{
        PendingRandomRequests, PendingRandomRequestsV0,
    };
    use drive::drive::Drive;
    use drive::grovedb::Transaction;
    use drive::util::storage_flags::StorageFlags;
    use simple_signer::signer::SimpleSigner;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    const SEED: [u8; 96] = [7; 96];

    /// A mutable `card` type: its `name`, a `rarity` drawn from 1 to 100 and indexed alone and
    /// with the name, and a free `note`.
    fn card_schema() -> Value {
        platform_value!({
            "type": "object",
            "documentsMutable": true,
            "indices": [
                { "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"] },
                {
                    "name": "byRarityAndName",
                    "properties": [{ "rarity": "asc" }, { "name": "asc" }],
                    "skipIfAbsent": ["rarity"]
                }
            ],
            "properties": {
                "name": { "type": "string", "maxLength": 32, "position": 0 },
                "rarity": {
                    "type": "u8",
                    "minimum": 1,
                    "maximum": 100,
                    "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                    "position": 1
                },
                "note": { "type": "string", "maxLength": 32, "position": 2 }
            },
            "required": ["name"],
            "additionalProperties": false
        })
    }

    /// One identity holding a `card` contract.
    struct CardFixture {
        platform: TempPlatform<MockCoreRPCLike>,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        identity: Identity,
        contract: DataContract,
        next_nonce: IdentityNonce,
        /// Whether its blocks carry the transitions in the split form.
        split: bool,
    }

    impl CardFixture {
        fn new() -> Self {
            Self::with_card(card_schema())
        }

        fn with_card(card_schema: Value) -> Self {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(5));

            let mut contract = get_data_contract_fixture(
                Some(identity.id()),
                0,
                platform_version.protocol_version,
            )
            .data_contract_owned();
            contract
                .set_document_schema("card", card_schema, true, &mut Vec::new(), platform_version)
                .expect("expected to add the card document type");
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
                .expect("expected to apply the contract");

            Self {
                platform,
                signer,
                key,
                identity,
                contract,
                next_nonce: 1,
                split: false,
            }
        }

        /// Has the next transitions come from another identity. Returns the one before it.
        fn sign_as(
            &mut self,
            (identity, signer, key): (Identity, SimpleSigner, IdentityPublicKey),
        ) -> (Identity, SimpleSigner, IdentityPublicKey) {
            (
                std::mem::replace(&mut self.identity, identity),
                std::mem::replace(&mut self.signer, signer),
                std::mem::replace(&mut self.key, key),
            )
        }

        fn card_data(rarity: Option<u8>, note: Option<&str>) -> BTreeMap<String, Value> {
            let mut data = BTreeMap::from([("name".to_string(), Value::Text("Ace".to_string()))]);
            if let Some(rarity) = rarity {
                data.insert("rarity".to_string(), Value::U8(rarity));
            }
            if let Some(note) = note {
                data.insert("note".to_string(), Value::Text(note.to_string()));
            }
            data
        }

        /// `transition` with its document's data set to exactly `data`, signed again.
        async fn send_as_given(
            &self,
            mut transition: StateTransition,
            data: BTreeMap<String, Value>,
        ) -> StateTransition {
            {
                let StateTransition::Batch(batch) = &mut transition else {
                    panic!("expected a batch transition");
                };
                let Some(BatchedTransitionMutRef::Document(document_transition)) =
                    batch.first_transition_mut()
                else {
                    panic!("expected a document transition");
                };
                *document_transition
                    .data_mut()
                    .expect("the document transition carries data") = data;
            }
            transition
                .sign_external(
                    &self.key,
                    &self.signer,
                    Some(|_, _| Ok(SecurityLevel::HIGH)),
                )
                .await
                .expect("expected to sign the transition again");
            transition
        }

        /// A create transition for a card holding exactly `data`.
        async fn create_transition(
            &mut self,
            data: BTreeMap<String, Value>,
            seed: u64,
        ) -> StateTransition {
            let platform_version = PlatformVersion::latest();
            let document_type = self
                .contract
                .document_type_for_name("card")
                .expect("expected the card document type");
            let mut rng = StdRng::seed_from_u64(seed);
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    self.identity.id(),
                    entropy,
                    DocumentFieldFillType::DoNotFillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random document");
            document
                .set_id_for_creation(document_type, &entropy.0, self.next_nonce, platform_version)
                .expect("expected to set the document id");
            *document.properties_mut() = data.clone();

            let transition = BatchTransition::new_document_creation_transition_from_document(
                document,
                document_type,
                entropy.0,
                &self.key,
                self.next_nonce,
                0,
                None,
                &self.signer,
                platform_version,
                None,
            )
            .await
            .expect("expected the create transition");
            self.next_nonce += 1;
            self.send_as_given(transition, data).await
        }

        /// A replace transition for `stored`, its revision bumped, holding exactly `data`.
        async fn replace_transition(
            &mut self,
            stored: &Document,
            data: BTreeMap<String, Value>,
        ) -> StateTransition {
            let platform_version = PlatformVersion::latest();
            let mut replacement = stored.clone();
            replacement
                .increment_revision()
                .expect("expected the revision to increment");
            let document_type = self
                .contract
                .document_type_for_name("card")
                .expect("expected the card document type");
            let transition = BatchTransition::new_document_replacement_transition_from_document(
                replacement,
                document_type,
                &self.key,
                self.next_nonce,
                0,
                None,
                &self.signer,
                platform_version,
                Some(StateTransitionCreationOptions {
                    signer_identity_id: Some(self.identity.id()),
                    ..Default::default()
                }),
            )
            .await
            .expect("expected the replace transition");
            self.next_nonce += 1;
            self.send_as_given(transition, data).await
        }

        fn process(&self, transition: &StateTransition) -> StateTransitionExecutionResult {
            self.process_in_block(transition, &self.platform.state.load())
        }

        /// Processes `transition` in a block whose platform state is `platform_state`.
        fn process_in_block(
            &self,
            transition: &StateTransition,
            platform_state: &PlatformState,
        ) -> StateTransitionExecutionResult {
            let transaction = self.platform.drive.grove.start_transaction();
            let processing_result = self.run_block(
                &[transition],
                platform_state,
                &BlockInfo::default(),
                &transaction,
                false,
            );
            self.platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit the transaction");
            processing_result.into_execution_results().remove(0)
        }

        /// Processes `transitions` in the block `block_info` with the state `platform_state`,
        /// as its proposer when `proposing`, into `transaction`.
        fn run_block(
            &self,
            transitions: &[&StateTransition],
            platform_state: &PlatformState,
            block_info: &BlockInfo,
            transaction: &Transaction,
            proposing: bool,
        ) -> StateTransitionsProcessingResult {
            let block = (platform_state, block_info);
            self.run_ordered(transitions, block, transaction, proposing, None)
        }

        fn run_ordered(
            &self,
            transitions: &[&StateTransition],
            (platform_state, block_info): (&PlatformState, &BlockInfo),
            transaction: &Transaction,
            proposing: bool,
            ordered: Option<OrderedRun<'_>>,
        ) -> StateTransitionsProcessingResult {
            let (txs, witnesses): (Vec<_>, Vec<_>) = transitions
                .iter()
                .map(|transition| match self.split {
                    true => {
                        let split = self.split_form_of(transition);
                        (split.transaction, split.witness.expect("a witness"))
                    }
                    false => {
                        let legacy = transition.serialize_to_bytes();
                        (legacy.expect("expected bytes"), vec![])
                    }
                })
                .unzip();
            let mut block = BlockTransactions::from(&txs);
            block.witnesses = Some(&witnesses);
            block.budget = 1 << 20;
            block.ordered = ordered;
            self.platform.drive.cache.data_contracts.clear_block_cache();
            self.platform
                .platform
                .process_raw_state_transitions(
                    block,
                    platform_state,
                    block_info,
                    transaction,
                    PlatformVersion::latest(),
                    proposing,
                    None,
                )
                .expect("expected to process the state transitions")
        }

        /// `transition` signed for its split form.
        async fn signed_for_split_form(&self, transition: &StateTransition) -> StateTransition {
            let mut transition = transition.clone();
            transition
                .sign_external_split(
                    &self.key,
                    &self.signer,
                    Some(|_, _| Ok(SecurityLevel::HIGH)),
                    Default::default(),
                    PlatformVersion::latest(),
                )
                .await
                .expect("expected to sign the split form");
            transition
        }

        fn split_form_of(&self, transition: &StateTransition) -> RawStateTransition {
            RawStateTransition::split(
                transition,
                Some(self.key.key_type()),
                PlatformVersion::latest(),
            )
            .expect("expected the split form")
        }

        /// Stores the consensus parameters that `InitChain` or the activation block would have
        /// stored: check tx reads the limit of a witness from them.
        fn install_consensus_params(&self) {
            let platform_version = PlatformVersion::latest();
            let params =
                activation_consensus_params(self.platform.config.network, platform_version)
                    .expect("expected the parameters");
            let transaction = self.platform.drive.grove.start_transaction();
            self.platform
                .store_consensus_params(&params, &transaction, platform_version)
                .expect("expected to store the parameters");
            self.platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit the transaction");
        }

        /// What check tx says of `transition`, first and again, in the legacy and the split form.
        async fn check_tx_results(
            &self,
            transition: &StateTransition,
        ) -> Vec<(CheckTxResult, Vec<ConsensusError>)> {
            let platform_version = PlatformVersion::latest();
            self.install_consensus_params();
            let state = self.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &self.platform.drive,
                state: &state,
                config: &self.platform.config,
                core_rpc: &self.platform.core_rpc,
            };
            let legacy = transition.serialize_to_bytes().expect("expected bytes");
            let split = self.split_form_of(&self.signed_for_split_form(transition).await);
            let mut results = vec![];
            for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                for input in [
                    CheckTxInput::Transaction(&legacy),
                    CheckTxInput::Pair(&split),
                ] {
                    let checked = self
                        .platform
                        .check_tx(input, level, &platform_ref, platform_version)
                        .expect("expected to check the transition");
                    let result = checked.data.expect("expected a result");
                    results.push((result, checked.errors));
                }
            }
            results
        }

        fn root_hash(&self, transaction: &Transaction) -> [u8; 32] {
            self.platform
                .drive
                .grove
                .root_hash(
                    Some(transaction),
                    &PlatformVersion::latest().drive.grove_version,
                )
                .unwrap()
                .expect("expected the root hash")
        }

        /// Has a proposer and a validator run `transitions` in a block with the state
        /// `platform_state`: the proposer leaves out the ones at `left_out`, without a trace in
        /// the state, and executes the others; a validator refuses the whole list for the same
        /// ones and gets the proposer's state from the block without them. Returns the documents
        /// the block asks the next one to draw for.
        fn assert_block_leaves_out(
            &self,
            transitions: &[&StateTransition],
            left_out: &[usize],
            platform_state: &PlatformState,
            block_info: &BlockInfo,
        ) -> Vec<Identifier> {
            let is_left_out = |result: &StateTransitionExecutionResult| {
                matches!(
                    result,
                    StateTransitionExecutionResult::NotExecuted(NotExecutedReason::RandomDrawWork)
                )
            };
            let grove = &self.platform.drive.grove;
            let start = || grove.start_transaction();
            let results_of = |processed: &StateTransitionsProcessingResult| {
                processed
                    .execution_results()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, result)| {
                        if is_left_out(result) {
                            return Some(index);
                        }
                        assert_success(result);
                        None
                    })
                    .collect::<Vec<_>>()
            };

            let proposed = start();
            let proposal = self.run_block(transitions, platform_state, block_info, &proposed, true);
            assert_eq!(results_of(&proposal), left_out);

            // Everybody builds the block of an order in this way.
            let ordered = start();
            let run = OrderedRun {
                without: &BTreeSet::new(),
                next: &|_| NextTransaction::Run,
            };
            let at = (platform_state, block_info);
            let build = self.run_ordered(transitions, at, &ordered, true, Some(run));
            assert_eq!(results_of(&build), left_out);
            assert_eq!(self.root_hash(&ordered), self.root_hash(&proposed));
            assert_eq!(build.random_requests(), proposal.random_requests());

            let refused = start();
            let refusal = self.run_block(transitions, platform_state, block_info, &refused, false);
            assert_eq!(results_of(&refusal), left_out);
            assert_eq!(
                refusal.failed_count(),
                left_out.len(),
                "a validator refuses a block with a failed state transition"
            );

            let block: Vec<&StateTransition> = transitions
                .iter()
                .enumerate()
                .filter(|(index, _)| !left_out.contains(index))
                .map(|(_, transition)| *transition)
                .collect();
            let validated = start();
            let validation = self.run_block(&block, platform_state, block_info, &validated, false);
            assert_eq!(validation.failed_count(), 0);
            assert_eq!(self.root_hash(&validated), self.root_hash(&proposed));
            assert_eq!(validation.random_requests(), proposal.random_requests());
            proposal
                .random_requests()
                .iter()
                .map(|request| request.document_id)
                .collect()
        }

        /// Draws the rarity of `card` from [`SEED`], as the block after the one that created
        /// it does.
        fn draw(&self, card: &Document) {
            let drawn = self
                .platform
                .drive
                .draw_random_document_properties(
                    &SEED,
                    &[RandomDocumentRequest {
                        contract_id: self.contract.id(),
                        document_type_name: "card".to_string(),
                        document_id: card.id(),
                    }],
                    &BlockInfo::default(),
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected the draw to run");
            assert_eq!(drawn.drawn, 1);
        }

        /// Proves the committed state `transition` wrote and verifies the proof as a client
        /// holding the card contract does: it cannot know the drawn value.
        fn verify_proof(&self, transition: &StateTransition) -> StateTransitionProofResult {
            let platform_version = PlatformVersion::latest();
            let proof = self
                .platform
                .drive
                .prove_state_transition(transition, None, platform_version)
                .expect("expected to prove the state transition")
                .into_data()
                .expect("expected proof bytes");
            let known_contracts: BTreeMap<Identifier, DataContract> =
                BTreeMap::from([(self.contract.id(), self.contract.clone())]);
            let (_, outcome) = Drive::verify_state_transition_was_executed_with_proof(
                transition,
                &BlockInfo::default(),
                &proof,
                &|id| Ok(known_contracts.get(id).cloned().map(Arc::new)),
                platform_version,
            )
            .expect("expected the proof to verify");
            outcome.into_result()
        }

        fn stored_cards(&self) -> Vec<Document> {
            let platform_version = PlatformVersion::latest();
            let query = DriveDocumentQuery::from_sql_expr(
                "select * from card",
                &self.contract,
                Some(&self.platform.config.drive),
                platform_version,
            )
            .expect("expected a document query");
            self.platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected a query result")
                .documents()
                .to_vec()
        }
    }

    /// The state of a block that hands the chain over to `next_quorum`, or keeps it.
    fn block_state_handing_over(state: &PlatformState, next_quorum: QuorumHash) -> PlatformState {
        let mut state = state.clone();
        state.set_next_validator_set_quorum_hash(Some(next_quorum));
        state
    }

    fn created_document_id(transition: &StateTransition) -> Identifier {
        let StateTransition::Batch(batch) = transition else {
            panic!("expected a batch transition");
        };
        let Some(BatchedTransitionRef::Document(create)) = batch.first_transition() else {
            panic!("expected a document transition");
        };
        create.base().id()
    }

    fn rarity_of(document: &Document) -> Option<u8> {
        document
            .properties()
            .get("rarity")
            .and_then(|value| value.to_integer::<u8>().ok())
    }

    /// The rarity of the single document `proof_result` proves, which must be `card_id`'s and
    /// present.
    fn proved_rarity(proof_result: StateTransitionProofResult, card_id: Identifier) -> Option<u8> {
        let StateTransitionProofResult::VerifiedDocuments(documents) = proof_result else {
            panic!("expected the proof to show the documents, got {proof_result:?}");
        };
        assert_eq!(
            documents.len(),
            1,
            "the proof shows the transition's document alone: {documents:?}"
        );
        let document = documents
            .get(&card_id)
            .expect("the proof shows the card the transition wrote")
            .as_ref()
            .expect("the proof shows the card present");
        rarity_of(document)
    }

    fn assert_success(result: &StateTransitionExecutionResult) {
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "{result:?}"
        );
    }

    fn assert_not_generated(result: StateTransitionExecutionResult) {
        let StateTransitionExecutionResult::PaidConsensusError { error, .. } = result else {
            panic!("expected a paid consensus error, got {result:?}");
        };
        assert_matches!(
            error,
            ConsensusError::BasicError(BasicError::DocumentPropertyNotGeneratedError(e))
                if e.property() == "rarity" && e.function() == "sys.random.uniform"
        );
    }

    #[tokio::test]
    async fn should_create_the_document_without_the_value_then_prove_the_drawn_one() {
        let mut fixture = CardFixture::new();

        let transition = fixture
            .create_transition(CardFixture::card_data(None, None), 1)
            .await;
        assert_success(&fixture.process(&transition));
        let stored = fixture.stored_cards();
        assert_eq!(stored.len(), 1);
        assert_eq!(rarity_of(&stored[0]), None, "the card waits for its draw");
        let card_id = stored[0].id();
        // Its creator already proves the card, still without the rarity
        assert_eq!(
            proved_rarity(fixture.verify_proof(&transition), card_id),
            None
        );

        fixture.draw(&stored[0]);
        let drawn = rarity_of(&fixture.stored_cards()[0]).expect("a drawn rarity");
        assert!((1..=100).contains(&drawn));

        // The client that sent the create, which left the rarity out, reads the drawn value
        // from the proof of its own transition
        assert_eq!(
            proved_rarity(fixture.verify_proof(&transition), card_id),
            Some(drawn)
        );
    }

    /// The draw belongs to the block that asked: it leaves a document out of a time window that
    /// had ended then, and of no other, though more may have when the next block writes it.
    #[tokio::test]
    async fn should_draw_with_the_block_info_of_the_block_that_asked() {
        let platform_version = PlatformVersion::latest();
        let mut schema = card_schema();
        schema["indices"] = platform_value!([{
            "name": "byRarityEachHour",
            "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
            "skipIfAbsent": ["rarity"],
            "timeRange": { "on": "$createdAt", "range": 3600, "step": 3600, "ttl": 3600 }
        }]);
        schema["required"] = platform_value!(["name", "$createdAt"]);
        let mut fixture = CardFixture::with_card(schema);
        let transition = fixture
            .create_transition(CardFixture::card_data(None, None), 1)
            .await;
        assert_success(&fixture.process(&transition));
        let drive = &fixture.platform.drive;
        let documents = vec![RandomDocumentRequest {
            contract_id: fixture.contract.id(),
            document_type_name: "card".to_string(),
            document_id: fixture.stored_cards()[0].id(),
        }];
        // The state after a block asked at `asked_in` and `draw` ran in the next one
        let after = |asked_in: BlockInfo, draw: &dyn Fn(&Transaction)| {
            let transaction = drive.grove.start_transaction();
            let pending = PendingRandomRequestsV0 {
                block_info: asked_in,
                protocol_version: platform_version.protocol_version,
                documents: documents.clone(),
            };
            drive
                .store_pending_random_requests(
                    &PendingRandomRequests::V0(pending),
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to store the requests");
            draw(&transaction);
            fixture.root_hash(&transaction)
        };
        let in_the_window = BlockInfo {
            time_ms: 5_000,
            height: 7,
            ..Default::default()
        };
        let past_the_window = BlockInfo {
            time_ms: 2 * 3_600_000,
            ..in_the_window
        };
        let drawn = [in_the_window, past_the_window].map(|asked_in| {
            let by_the_next_block = after(asked_in, &|transaction| {
                let refusal = fixture
                    .platform
                    .draw_pending_random_requests(Some(&SEED), transaction, platform_version)
                    .expect("expected the draw to run");
                assert!(refusal.is_none());
            });
            let as_of_the_asking_block = after(asked_in, &|transaction| {
                drive
                    .draw_random_document_properties(
                        &SEED,
                        &documents,
                        &asked_in,
                        Some(transaction),
                        platform_version,
                    )
                    .expect("expected the draw to run");
                drive
                    .delete_pending_random_requests(Some(transaction), platform_version)
                    .expect("expected to delete the requests");
            });
            assert_eq!(by_the_next_block, as_of_the_asking_block);
            by_the_next_block
        });
        assert_ne!(drawn[0], drawn[1]);
    }

    /// A create asking for a random value gives way in the mempool to everything else, whatever
    /// it pays: a block takes only some of them, and the ones it leaves must not take the place
    /// of others in the next. Among its own kind the one that pays more still comes first.
    #[tokio::test]
    async fn should_queue_a_create_with_a_random_value_behind_the_rest() {
        let mut plain_schema = card_schema();
        plain_schema["properties"]["rarity"]
            .remove("generatedFrom")
            .expect("expected to remove the function");
        let mut priorities = vec![];
        for (schema, rarity, fee_increase) in [
            (plain_schema.clone(), Some(5), 1),
            (plain_schema, Some(5), 0),
            (card_schema(), None, UserFeeIncrease::MAX),
            (card_schema(), None, 1),
            (card_schema(), None, 0),
        ] {
            let mut fixture = CardFixture::with_card(schema);
            fixture.install_consensus_params();
            let data = CardFixture::card_data(rarity, None);
            let mut transition = fixture.create_transition(data.clone(), 1).await;
            transition.set_user_fee_increase(fee_increase);
            let transition = fixture.send_as_given(transition, data).await;
            let mut of_this_one = vec![];
            for (result, errors) in fixture.check_tx_results(&transition).await {
                assert!(errors.is_empty(), "{errors:?}");
                of_this_one.push(result.priority);
            }
            priorities.push(of_this_one);
        }
        assert_eq!(priorities[1], [0; 4]);
        // Whatever form it is in, each comes before all the ones after it
        for (before, after) in priorities.iter().zip(&priorities[1..]) {
            assert!(before.iter().min() > after.iter().max(), "{priorities:?}");
        }
    }

    #[tokio::test]
    async fn should_refuse_a_create_that_picks_the_value() {
        let mut fixture = CardFixture::new();

        let transition = fixture
            .create_transition(CardFixture::card_data(Some(100), None), 2)
            .await;
        assert_not_generated(fixture.process(&transition));
        assert!(fixture.stored_cards().is_empty());
    }

    #[tokio::test]
    async fn should_refuse_a_wrong_typed_indexed_value_with_the_schema_and_bump_the_nonce() {
        // The create prepays the entries the draw adds to `byRarityAndName`, which key its
        // name: the prepayment is charged once the schema holds, so a name of the wrong type
        // meets the schema's paid refusal, which bumps the nonce, not an internal error
        let mut fixture = CardFixture::new();
        let mut data = CardFixture::card_data(None, None);
        data.insert("name".to_string(), Value::Bool(false));
        let transition = fixture.create_transition(data, 4).await;

        let result = fixture.process(&transition);
        assert_matches!(
            result,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                ..
            },
            "{result:?}"
        );
        assert!(fixture.stored_cards().is_empty());
        assert_eq!(
            fixture
                .platform
                .drive
                .fetch_identity_contract_nonce(
                    fixture.identity.id().to_buffer(),
                    fixture.contract.id().to_buffer(),
                    true,
                    None,
                    PlatformVersion::latest(),
                )
                .expect("expected to fetch the nonce")
                .map(|nonce| nonce & dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER),
            Some(1),
            "the refused create bumped the nonce"
        );
    }

    #[tokio::test]
    async fn should_keep_the_drawn_value_on_a_replace() {
        let mut fixture = CardFixture::new();

        let transition = fixture
            .create_transition(CardFixture::card_data(None, None), 3)
            .await;
        assert_success(&fixture.process(&transition));
        fixture.draw(&fixture.stored_cards()[0]);
        let drawn = fixture.stored_cards().remove(0);
        let rarity = rarity_of(&drawn).expect("a drawn rarity");

        // Left out, the drawn value is kept
        let transition = fixture
            .replace_transition(&drawn, CardFixture::card_data(None, Some("kept")))
            .await;
        assert_success(&fixture.process(&transition));
        let replaced = fixture.stored_cards().remove(0);
        assert_eq!(replaced.get("note"), Some(&Value::Text("kept".to_string())));
        assert_eq!(rarity_of(&replaced), Some(rarity));
        assert_eq!(
            proved_rarity(fixture.verify_proof(&transition), replaced.id()),
            Some(rarity)
        );

        // Another value cannot be picked
        let other = if rarity == 100 { 99 } else { rarity + 1 };
        let transition = fixture
            .replace_transition(&replaced, CardFixture::card_data(Some(other), None))
            .await;
        assert_not_generated(fixture.process(&transition));
        assert_eq!(rarity_of(&fixture.stored_cards()[0]), Some(rarity));
    }

    #[tokio::test]
    async fn should_keep_a_replaced_document_waiting_for_its_draw() {
        let mut fixture = CardFixture::new();
        let transition = fixture
            .create_transition(CardFixture::card_data(None, None), 6)
            .await;
        assert_success(&fixture.process(&transition));
        let pending = fixture.stored_cards().remove(0);

        // The value nobody drew yet cannot be sent
        let transition = fixture
            .replace_transition(&pending, CardFixture::card_data(Some(7), None))
            .await;
        assert_not_generated(fixture.process(&transition));

        let transition = fixture
            .replace_transition(&pending, CardFixture::card_data(None, Some("kept")))
            .await;
        assert_success(&fixture.process(&transition));
        let replaced = fixture.stored_cards().remove(0);
        assert_eq!(replaced.get("note"), Some(&Value::Text("kept".to_string())));
        assert_eq!(rarity_of(&replaced), None);
        assert_eq!(
            proved_rarity(fixture.verify_proof(&transition), replaced.id()),
            None
        );

        fixture.draw(&replaced);
        let drawn = fixture.stored_cards().remove(0);
        assert!(rarity_of(&drawn).is_some());
        assert_eq!(drawn.get("note"), Some(&Value::Text("kept".to_string())));
    }

    /// Document permissions let the contract owner annotate another's card. Its replace neither
    /// names the rarity, which it could not be granted, nor touches it, drawn or not.
    #[tokio::test]
    async fn should_keep_the_value_on_a_replace_by_an_identity_that_does_not_own_the_document() {
        let mut schema = card_schema();
        schema
            .insert(
                "permissions".to_string(),
                platform_value!({
                    "anyoneCreates": {
                        "roles": "$authenticated", "actions": ["create"], "fields": ["*"]
                    },
                    "contractOwnerAnnotates": {
                        "roles": "$contractOwner", "actions": ["replace"], "fields": ["note"]
                    }
                }),
            )
            .expect("the schema is a map");
        let mut fixture = CardFixture::with_card(schema);
        let holder = setup_identity(&mut fixture.platform, 959, dash_to_credits!(5));
        let contract_owner = fixture.sign_as(holder);
        let transition = fixture
            .create_transition(CardFixture::card_data(None, None), 9)
            .await;
        assert_success(&fixture.process(&transition));
        let pending = fixture.stored_cards().remove(0);
        fixture.sign_as(contract_owner);

        let transition = fixture
            .replace_transition(&pending, CardFixture::card_data(None, Some("waiting")))
            .await;
        assert_success(&fixture.process(&transition));
        let annotated = fixture.stored_cards().remove(0);
        assert_eq!(annotated.owner_id(), pending.owner_id());
        assert_ne!(annotated.owner_id(), fixture.identity.id());
        assert_eq!(rarity_of(&annotated), None);

        fixture.draw(&annotated);
        let drawn = fixture.stored_cards().remove(0);
        let rarity = rarity_of(&drawn).expect("a drawn rarity");
        let transition = fixture
            .replace_transition(&drawn, CardFixture::card_data(None, Some("drawn")))
            .await;
        assert_success(&fixture.process(&transition));
        let annotated = fixture.stored_cards().remove(0);
        assert_eq!(annotated.get("note"), Some(&Value::from("drawn")));
        assert_eq!(annotated.owner_id(), pending.owner_id());
        assert_eq!(rarity_of(&annotated), Some(rarity));
    }

    /// The block that switches to protocol version 17 still runs under the Tenderdash consensus
    /// version of 16, whose blocks carry no seed, so nothing could draw the rarity.
    #[tokio::test]
    async fn should_leave_a_random_document_out_of_the_block_switching_to_protocol_version_17() {
        let mut fixture = CardFixture::new();
        let create = fixture
            .create_transition(CardFixture::card_data(None, None), 4)
            .await;
        let state = fixture.platform.state.load().as_ref().clone();
        let mut switching = state.clone();
        switching.set_switched_from_protocol_version(Some(16));
        for block_info in blocks() {
            assert!(fixture
                .assert_block_leaves_out(&[&create], &[0], &switching, &block_info)
                .is_empty());
            assert_eq!(
                fixture.assert_block_leaves_out(&[&create], &[], &state, &block_info),
                vec![created_document_id(&create)]
            );
        }
    }

    /// The genesis block, where a proposer rolls nothing back, and a later one.
    fn blocks() -> [BlockInfo; 2] {
        [1, 42].map(|height| BlockInfo {
            height,
            ..Default::default()
        })
    }

    /// The genesis block takes no batch of several items.
    fn takes_batches(block_info: &BlockInfo) -> bool {
        block_info.height > 1
    }

    #[tokio::test]
    async fn should_leave_a_random_document_out_of_a_block_handing_over_to_another_quorum() {
        let mut fixture = CardFixture::new();
        let create = fixture
            .create_transition(CardFixture::card_data(None, None), 5)
            .await;
        let state = fixture.platform.state.load().as_ref().clone();
        let other = QuorumHash::from_byte_array([0xab; 32]);
        let handing_over = block_state_handing_over(&state, other);
        // A rotation that comes back to the same quorum hands nothing over
        let kept = block_state_handing_over(&state, state.current_validator_set_quorum_hash());
        for block_info in blocks() {
            assert!(fixture
                .assert_block_leaves_out(&[&create], &[0], &handing_over, &block_info)
                .is_empty());
            assert_eq!(
                fixture.assert_block_leaves_out(&[&create], &[], &kept, &block_info),
                vec![created_document_id(&create)]
            );
        }
    }

    /// The contract of a card registered earlier in the same block is found through the block's
    /// transaction, by the proposer and the validator alike.
    #[tokio::test]
    async fn should_count_the_draw_work_of_a_contract_created_in_the_same_block() {
        let platform_version = PlatformVersion::latest();
        let mut fixture = CardFixture::new();
        let contract = {
            let identity_nonce = 1;
            let mut contract =
                get_data_contract_fixture(Some(fixture.identity.id()), identity_nonce, 17)
                    .data_contract_owned();
            for name in contract
                .document_types()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
            {
                contract.document_types_mut().remove(&name);
            }
            contract
                .set_document_schema(
                    "card",
                    card_schema(),
                    true,
                    &mut Vec::new(),
                    platform_version,
                )
                .expect("expected to add the card document type");
            contract
        };
        let register = DataContractCreateTransition::new_from_data_contract(
            contract.clone(),
            1,
            &fixture.identity.clone().into_partial_identity_info(),
            fixture.key.id(),
            &fixture.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the contract create transition");
        fixture.contract = contract;
        // Registering a contract takes its owner's first nonce for it
        fixture.next_nonce = 2;
        let create = fixture
            .create_transition(CardFixture::card_data(None, None), 7)
            .await;

        let state = fixture.platform.state.load().as_ref().clone();
        let handing_over =
            block_state_handing_over(&state, QuorumHash::from_byte_array([0xab; 32]));
        for block_info in blocks() {
            assert_eq!(
                fixture.assert_block_leaves_out(&[&register, &create], &[], &state, &block_info),
                vec![created_document_id(&create)]
            );
            assert!(fixture
                .assert_block_leaves_out(&[&register, &create], &[1], &handing_over, &block_info)
                .is_empty());
        }
    }

    /// A card whose draw takes 64 units of work, the most a type may: two for itself and its
    /// rarity, two for its entry by rarity, and three for each of its entries by rarity in the
    /// 20 windows it was created in.
    fn heavy_card_schema() -> Value {
        let mut schema = card_schema();
        let indices = platform_value!([
            {
                "name": "byRarity",
                "properties": [{ "rarity": "asc" }],
                "skipIfAbsent": ["rarity"]
            },
            {
                "name": "byWindowAndRarity",
                "properties": [{ "$createdAt": "asc" }, { "rarity": "asc" }],
                "timeRange": { "on": "$createdAt", "range": 72_000, "step": 3_600 },
                "skipIfAbsent": ["rarity"]
            }
        ]);
        schema
            .insert("indices".to_string(), indices)
            .expect("the schema is a map");
        schema["required"]
            .push(Value::Text("$createdAt".to_string()))
            .expect("the required properties are a list");
        schema
    }

    /// Whatever form the creates are in.
    #[tokio::test]
    async fn should_fill_a_block_up_to_exactly_the_limit_of_draw_work() {
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let limits = &PlatformVersion::latest().system_limits;
        let block_limit = limits.max_random_draw_work_per_block.expect("a limit");
        let work = fixture
            .contract
            .document_type_for_name("card")
            .expect("expected the card document type")
            .random_draw_work();
        assert_eq!(Some(work), limits.max_random_draw_work_per_document);
        let fitting = (block_limit / work) as usize;
        assert_eq!(
            fitting as u32 * work,
            block_limit,
            "the cards fill the block"
        );

        let (mut legacy, mut split) = (vec![], vec![]);
        for number in 0..fitting as u64 + 2 {
            let create = fixture
                .create_transition(CardFixture::card_data(None, None), 100 + number)
                .await;
            split.push(fixture.signed_for_split_form(&create).await);
            legacy.push(create);
        }
        let state = fixture.platform.state.load().as_ref().clone();
        for (split, creates) in [(false, legacy), (true, split)] {
            fixture.split = split;
            let creates: Vec<&StateTransition> = creates.iter().collect();
            for block_info in blocks() {
                let drawn = fixture.assert_block_leaves_out(
                    &creates,
                    &[fitting, fitting + 1],
                    &state,
                    &block_info,
                );
                assert_eq!(drawn.len(), fitting);
            }
        }
    }

    /// The block would leave out the others, and all of them where another quorum follows.
    #[tokio::test]
    async fn should_order_no_more_draw_work_than_a_block_may_ask_for() {
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let core = &mut fixture.platform.core_rpc;
        core.expect_get_best_chain_lock().returning(|| {
            Ok(ChainLock {
                block_height: 1,
                block_hash: BlockHash::all_zeros(),
                signature: [0; 96].into(),
            })
        });
        let version = PlatformVersion::latest();
        let limits = &version.system_limits;
        let fitting = limits.max_random_draw_work_per_block.expect("a limit")
            / limits.max_random_draw_work_per_document.expect("a limit");
        let mut creates = Vec::new();
        for number in 0..u64::from(fitting) + 2 {
            let card = CardFixture::card_data(None, None);
            let create = fixture.create_transition(card, 100 + number).await;
            creates.push(create.serialize_to_bytes().expect("expected bytes"));
        }
        let drive = &fixture.platform.drive;
        for (next_term, expected) in [(1, fitting as usize), (2, 0)] {
            let rules = |term| BlockRulesV0 {
                term,
                ..Default::default()
            };
            let schedule = BlockSchedule::V0(BlockScheduleV0 {
                block_times_ms: vec![0],
                rules: [rules(1), rules(1), rules(next_term), rules(next_term)],
                term_since_ms: 0,
            });
            drive
                .store_block_schedule(&schedule, None, version)
                .expect("expected to store the schedule");
            let taken = picks(&fixture.platform, &creates, &[], &[]);
            assert_eq!(taken.iter().filter(|taken| **taken).count(), expected);
        }
    }

    /// A dishonest proposer can order more of them than a block may hold, again and again.
    #[tokio::test]
    async fn should_order_a_create_however_often_blocks_had_no_room_for_its_draws() {
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let core = &mut fixture.platform.core_rpc;
        core.expect_get_best_chain_lock()
            .returning(|| Err(CoreRpcError::UnexpectedStructure("no lock".to_string())));
        let rules = [1, 1, 1, 1].map(|term| BlockRulesV0 {
            term,
            ..Default::default()
        });
        let schedule = BlockSchedule::V0(BlockScheduleV0 {
            block_times_ms: vec![0],
            rules,
            term_since_ms: 0,
        });
        let drive = &fixture.platform.drive;
        drive
            .store_block_schedule(&schedule, None, PlatformVersion::latest())
            .expect("expected to store the schedule");
        let card = CardFixture::card_data(None, None);
        let create = fixture.create_transition(card, 100).await;
        let create = [create.serialize_to_bytes().expect("expected bytes")];
        assert_eq!(check(&fixture.platform, &create[0], false).0, 0);
        let party = fixture.platform.party(&create[0], &[]).expect("a party");
        assert!(!party.may_have_place, "draws have a room of their own");
        let left_out = [create[0].clone(), create[0].clone(), create[0].clone()];
        assert_eq!(picks(&fixture.platform, &create, &[], &left_out), [true]);
        // It only goes after its signer's others, which nobody holds it against.
        let card = CardFixture::card_data(None, None);
        let other = fixture.create_transition(card, 101).await;
        let other = other.serialize_to_bytes().expect("expected bytes");
        let platform = &fixture.platform;
        assert_eq!(check(platform, &other, false).0, 0);
        assert_eq!(first_of(platform, &[&create[0], &other], &[], &left_out), 1);
    }

    /// The items of `transitions` in one batch.
    async fn in_one_batch(
        fixture: &CardFixture,
        transitions: Vec<StateTransition>,
    ) -> StateTransition {
        let transitions = transitions
            .iter()
            .flat_map(|transition| {
                let StateTransition::Batch(batch) = transition else {
                    panic!("expected a batch");
                };
                batch.transitions_iter()
            })
            .map(|item| item.to_owned_transition())
            .collect();
        let mut batch: StateTransition = BatchTransition::V1(BatchTransitionV1 {
            owner_id: fixture.identity.id(),
            transitions,
            ..Default::default()
        })
        .into();
        batch
            .sign_external(
                &fixture.key,
                &fixture.signer,
                Some(|_, _| Ok(SecurityLevel::HIGH)),
            )
            .await
            .expect("expected to sign the batch");
        batch
    }

    /// So many creates of a card in one batch.
    async fn batch_of(fixture: &mut CardFixture, count: u64, seed: u64) -> StateTransition {
        let mut creates = Vec::new();
        for number in 0..count {
            let card = CardFixture::card_data(None, None);
            creates.push(fixture.create_transition(card, seed + number).await);
        }
        in_one_batch(fixture, creates).await
    }

    /// No block could ever hold it, so it is refused before it is executed, and what a block can hold
    /// is not, in whatever form it comes.
    #[tokio::test]
    async fn should_refuse_a_transition_that_asks_for_more_draw_work_than_a_block_may() {
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let limits = &PlatformVersion::latest().system_limits;
        let most = limits.max_random_draw_work_per_block.expect("a limit");
        let each = limits.max_random_draw_work_per_document.expect("a limit");
        let fitting = u64::from(most / each);
        let fits = batch_of(&mut fixture, fitting, 300).await;
        let too_much = batch_of(&mut fixture, fitting + 1, 400).await;
        let error = RandomDrawWorkExceededError::new(most + each, most);
        let error = ConsensusError::from(error);
        let state = fixture.platform.state.load().as_ref().clone();
        for split in [false, true] {
            fixture.split = split;
            let [fits, too_much] = match split {
                false => [fits.clone(), too_much.clone()],
                true => [
                    fixture.signed_for_split_form(&fits).await,
                    fixture.signed_for_split_form(&too_much).await,
                ],
            };
            for block_info in blocks().into_iter().filter(takes_batches) {
                let drawn = fixture.assert_block_leaves_out(&[&fits], &[], &state, &block_info);
                assert_eq!(drawn.len() as u64, fitting);
                for proposing in [true, false] {
                    let transaction = fixture.platform.drive.grove.start_transaction();
                    let before = fixture.root_hash(&transaction);
                    let processed = fixture.run_block(
                        &[&too_much],
                        &state,
                        &block_info,
                        &transaction,
                        proposing,
                    );
                    assert_matches!(
                        processed.execution_results().as_slice(),
                        [StateTransitionExecutionResult::UnpaidConsensusError(found)]
                            if *found == error
                    );
                    assert!(processed.random_requests().is_empty());
                    assert_eq!(fixture.root_hash(&transaction), before);
                }
            }
        }
        for (batch, refusals) in [(&fits, vec![]), (&too_much, vec![error])] {
            for (result, errors) in fixture.check_tx_results(batch).await {
                assert_eq!(errors, refusals);
                // One that fits comes after all that draw nothing, as a single create does
                assert_eq!(result.priority < 0, errors.is_empty());
            }
        }
    }

    /// The same draws in two state transitions are not refused: the second one waits for the next
    /// block.
    #[tokio::test]
    async fn should_keep_for_later_what_only_another_block_has_draw_work_for() {
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let limits = &PlatformVersion::latest().system_limits;
        let fitting = limits.max_random_draw_work_per_block.expect("a limit")
            / limits.max_random_draw_work_per_document.expect("a limit");
        let first = batch_of(&mut fixture, fitting.into(), 300).await;
        let card = CardFixture::card_data(None, None);
        let second = fixture.create_transition(card, 400).await;
        let state = fixture.platform.state.load().as_ref().clone();
        for block_info in blocks().into_iter().filter(takes_batches) {
            let drawn =
                fixture.assert_block_leaves_out(&[&first, &second], &[1], &state, &block_info);
            assert_eq!(drawn.len(), fitting as usize);
        }
    }

    /// Only a create that executes takes work: one refused for a fee leaves its share.
    #[tokio::test]
    async fn should_count_no_work_for_a_refused_create() {
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let limits = &PlatformVersion::latest().system_limits;
        let fitting = limits.max_random_draw_work_per_block.expect("a limit")
            / limits.max_random_draw_work_per_document.expect("a limit");
        let mut transitions = vec![
            fixture
                .create_transition(CardFixture::card_data(Some(5), None), 200)
                .await,
        ];
        for number in 0..u64::from(fitting) {
            transitions.push(
                fixture
                    .create_transition(CardFixture::card_data(None, None), 201 + number)
                    .await,
            );
        }
        let state = fixture.platform.state.load().as_ref().clone();
        let transitions: Vec<&StateTransition> = transitions.iter().collect();
        for proposing in [true, false] {
            let transaction = fixture.platform.drive.grove.start_transaction();
            let processed = fixture.run_block(
                &transitions,
                &state,
                &BlockInfo {
                    height: 42,
                    ..Default::default()
                },
                &transaction,
                proposing,
            );
            assert_eq!(processed.invalid_paid_count(), 1);
            assert_eq!(processed.valid_count(), fitting as usize);
            assert_eq!(processed.random_requests().len(), fitting as usize);
        }
    }

    /// The card `create` creates, as it is stored before its draw.
    fn created_card(fixture: &CardFixture, create: &StateTransition) -> Document {
        Document::V0(DocumentV0 {
            id: created_document_id(create),
            owner_id: fixture.identity.id(),
            properties: CardFixture::card_data(None, None),
            revision: Some(1),
            ..Default::default()
        })
    }

    /// The rarity of the card each item of the batch wrote, as the proof of the batch shows it:
    /// `None` for a card that is gone, `Some(None)` for one that waits.
    fn proved_rarities(proof_result: StateTransitionProofResult) -> Vec<Option<Option<u8>>> {
        let StateTransitionProofResult::VerifiedBatchFinalState(state) = proof_result else {
            panic!("expected the state the batch left, got {proof_result:?}");
        };
        state
            .items
            .iter()
            .map(|item| match item.entries.as_slice() {
                [entry] => match &entry.state {
                    EntryState::Absent => None,
                    EntryState::Value(StateValue::Document(card)) => Some(rarity_of(card)),
                    other => panic!("expected a card, got {other:?}"),
                },
                other => panic!("expected one card for each item, got {other:?}"),
            })
            .collect()
    }

    /// A second batch in the block replaces, deletes and hands over what the first one created.
    /// The block asks for one draw for each create, in the order of the items, and the next block
    /// draws the value each card would have had alone, for whoever holds it then.
    #[tokio::test]
    async fn should_draw_for_each_create_of_a_batch_whatever_the_block_did_to_its_cards() {
        let platform_version = PlatformVersion::latest();
        let mut schema = card_schema();
        schema
            .insert("transferable".to_string(), Value::U8(1))
            .expect("the schema is a map");
        let mut fixture = CardFixture::with_card(schema);
        let (holder, ..) = setup_identity(&mut fixture.platform, 959, dash_to_credits!(5));

        let mut creates = vec![];
        for seed in 0..4 {
            let card = CardFixture::card_data(None, None);
            creates.push(fixture.create_transition(card, 500 + seed).await);
        }
        let cards: Vec<Document> = creates
            .iter()
            .map(|create| created_card(&fixture, create))
            .collect();
        let changed = CardFixture::card_data(None, Some("changed"));
        let mut changes = vec![fixture.replace_transition(&cards[1], changed).await];
        let document_type = fixture
            .contract
            .document_type_for_name("card")
            .expect("expected the card document type");
        let deletion = BatchTransition::new_document_deletion_transition_from_document(
            cards[2].clone(),
            document_type,
            &fixture.key,
            fixture.next_nonce,
            0,
            None,
            &fixture.signer,
            platform_version,
            None,
        );
        changes.push(deletion.await.expect("expected the deletion"));
        let mut handed_over = cards[3].clone();
        handed_over
            .increment_revision()
            .expect("expected the revision to increment");
        let transfer = BatchTransition::new_document_transfer_transition_from_document(
            handed_over,
            document_type,
            holder.id(),
            &fixture.key,
            fixture.next_nonce + 1,
            0,
            None,
            &fixture.signer,
            platform_version,
            None,
        );
        changes.push(transfer.await.expect("expected the transfer"));
        fixture.next_nonce += 2;

        let created: Vec<Identifier> = cards.iter().map(|card| card.id()).collect();
        let rarity_alone = |card: &Document| {
            let mut card = card.clone();
            fixture
                .contract
                .document_type_for_name("card")
                .expect("expected the card document type")
                .draw_pending_random_properties(&mut card, &SEED, platform_version)
                .expect("expected to draw the rarity");
            rarity_of(&card)
        };
        let expected: Vec<Option<u8>> = cards.iter().map(rarity_alone).collect();
        assert!(expected.iter().all(Option::is_some));
        let created_by = in_one_batch(&fixture, creates).await;
        let changed_by = in_one_batch(&fixture, changes).await;
        let block_info = blocks()[1];
        let state = fixture.platform.state.load().as_ref().clone();
        let split = [
            fixture.signed_for_split_form(&created_by).await,
            fixture.signed_for_split_form(&changed_by).await,
        ];
        fixture.split = true;
        let of_split =
            fixture.assert_block_leaves_out(&[&split[0], &split[1]], &[], &state, &block_info);
        assert_eq!(of_split, created);
        fixture.split = false;
        let batches = [&created_by, &changed_by];
        let of_legacy = fixture.assert_block_leaves_out(&batches, &[], &state, &block_info);
        assert_eq!(of_legacy, created);

        let commit = |transaction| {
            let grove = &fixture.platform.drive.grove;
            grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit the transaction");
        };
        let transaction = fixture.platform.drive.grove.start_transaction();
        let processed = fixture.run_block(&batches, &state, &block_info, &transaction, false);
        let asks = fixture
            .platform
            .store_random_requests(
                processed.random_requests(),
                &block_info,
                &transaction,
                platform_version,
            )
            .expect("expected to store the requests");
        assert!(asks);
        commit(transaction);
        let waits = Some(None);
        assert_eq!(
            proved_rarities(fixture.verify_proof(&created_by)),
            [waits, waits, None, waits]
        );
        assert_eq!(
            proved_rarities(fixture.verify_proof(&changed_by)),
            [waits, None, waits]
        );

        let transaction = fixture.platform.drive.grove.start_transaction();
        let refusal = fixture
            .platform
            .draw_pending_random_requests(Some(&SEED), &transaction, platform_version)
            .expect("expected the draw to run");
        assert!(refusal.is_none());
        commit(transaction);
        let drawn: Vec<_> = expected.iter().copied().map(Some).collect();
        assert_eq!(
            proved_rarities(fixture.verify_proof(&created_by)),
            [drawn[0], drawn[1], None, drawn[3]]
        );
        assert_eq!(
            proved_rarities(fixture.verify_proof(&changed_by)),
            [drawn[1], None, drawn[3]]
        );

        let stored: BTreeMap<Identifier, Document> = fixture
            .stored_cards()
            .into_iter()
            .map(|card| (card.id(), card))
            .collect();
        assert_eq!(stored.len(), 3);
        assert!(!stored.contains_key(&created[2]));
        for number in [0, 1, 3] {
            assert_eq!(rarity_of(&stored[&created[number]]), expected[number]);
        }
        let note = stored[&created[1]].get("note");
        assert_eq!(note, Some(&Value::from("changed")));
        assert_eq!(stored[&created[3]].owner_id(), holder.id());
    }

    /// No item of a batch can name the document an earlier one of it creates.
    #[tokio::test]
    async fn should_refuse_a_batch_that_deletes_the_card_it_creates() {
        let mut fixture = CardFixture::new();
        let card = CardFixture::card_data(None, None);
        let create = fixture.create_transition(card, 650).await;
        let deletion = BatchTransition::new_document_deletion_transition_from_document(
            created_card(&fixture, &create),
            fixture
                .contract
                .document_type_for_name("card")
                .expect("expected the card document type"),
            &fixture.key,
            fixture.next_nonce,
            0,
            None,
            &fixture.signer,
            PlatformVersion::latest(),
            None,
        );
        let deletion = deletion.await.expect("expected the deletion");
        let batch = in_one_batch(&fixture, vec![create, deletion]).await;
        let state = fixture.platform.state.load().as_ref().clone();
        for proposing in [true, false] {
            let transaction = fixture.platform.drive.grove.start_transaction();
            let processed =
                fixture.run_block(&[&batch], &state, &blocks()[1], &transaction, proposing);
            assert_matches!(
                processed.execution_results().as_slice(),
                [StateTransitionExecutionResult::UnpaidConsensusError(
                    ConsensusError::BasicError(
                        BasicError::DuplicateDocumentTransitionsWithIdsError(_)
                    )
                )]
            );
            assert!(processed.random_requests().is_empty());
        }
    }

    /// A batch refused at a later item, after its first ones created their cards, asks for
    /// nothing, and leaves the block its whole draw work.
    #[tokio::test]
    async fn should_ask_for_nothing_when_a_later_item_undoes_the_batch() {
        let platform_version = PlatformVersion::latest();
        let mut fixture = CardFixture::with_card(heavy_card_schema());
        let limits = &platform_version.system_limits;
        let fitting = limits.max_random_draw_work_per_block.expect("a limit")
            / limits.max_random_draw_work_per_document.expect("a limit");
        let mut items = vec![];
        for (number, picked) in [None, None, Some(5)].into_iter().enumerate() {
            let card = CardFixture::card_data(picked, None);
            items.push(fixture.create_transition(card, 600 + number as u64).await);
        }
        let undone: Vec<Identifier> = items.iter().map(created_document_id).collect();
        let batch = in_one_batch(&fixture, items).await;
        let mut creates = vec![];
        for number in 0..u64::from(fitting) {
            let card = CardFixture::card_data(None, None);
            creates.push(fixture.create_transition(card, 700 + number).await);
        }
        let state = fixture.platform.state.load().as_ref().clone();
        let block_info = blocks()[1];
        for split in [false, true] {
            fixture.split = split;
            let mut transitions = vec![];
            for transition in std::iter::once(&batch).chain(&creates) {
                transitions.push(match split {
                    true => fixture.signed_for_split_form(transition).await,
                    false => transition.clone(),
                });
            }
            let transitions: Vec<&StateTransition> = transitions.iter().collect();
            let roots = [true, false].map(|proposing| {
                let transaction = fixture.platform.drive.grove.start_transaction();
                let alone = fixture.run_block(
                    &transitions[..1],
                    &state,
                    &block_info,
                    &transaction,
                    proposing,
                );
                assert_matches!(
                    alone.execution_results().as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::BasicError(
                            BasicError::DocumentPropertyNotGeneratedError(_)
                        ),
                        ..
                    }]
                );
                assert!(alone.random_requests().is_empty());
                let asks = fixture
                    .platform
                    .store_random_requests(
                        alone.random_requests(),
                        &block_info,
                        &transaction,
                        platform_version,
                    )
                    .expect("expected nothing to store");
                assert!(!asks);

                let transaction = fixture.platform.drive.grove.start_transaction();
                let processed =
                    fixture.run_block(&transitions, &state, &block_info, &transaction, proposing);
                assert_eq!(processed.invalid_paid_count(), 1);
                assert_eq!(processed.valid_count(), creates.len());
                let asked: Vec<Identifier> = processed
                    .random_requests()
                    .iter()
                    .map(|request| request.document_id)
                    .collect();
                let created: Vec<Identifier> = creates.iter().map(created_document_id).collect();
                assert_eq!(asked, created);
                assert!(undone.iter().all(|card| !asked.contains(card)));
                fixture.root_hash(&transaction)
            });
            assert_eq!(roots[0], roots[1]);
        }
    }

    /// Every create of a batch pays for its own draw and seed.
    #[tokio::test]
    async fn should_charge_each_create_of_a_batch_for_its_draw() {
        let platform_version = PlatformVersion::latest();
        let mut plain_schema = card_schema();
        plain_schema["properties"]["rarity"]
            .remove("generatedFrom")
            .expect("expected to remove the function");
        let count = 3;
        let mut fees = vec![];
        for schema in [plain_schema, card_schema()] {
            let mut fixture = CardFixture::with_card(schema);
            let batch = batch_of(&mut fixture, count, 800).await;
            let state = fixture.platform.state.load().as_ref().clone();
            let transaction = fixture.platform.drive.grove.start_transaction();
            let processed = fixture.run_block(&[&batch], &state, &blocks()[1], &transaction, false);
            assert_eq!(processed.valid_count(), 1);
            fees.push(processed.aggregated_fees().processing_fee);
        }
        let schedule = &platform_version.fee_version.random_draw;
        let work = CardFixture::new()
            .contract
            .document_type_for_name("card")
            .expect("expected the card document type")
            .random_draw_work();
        let draw = u64::from(work) * schedule.draw_processing_per_work + schedule.seed_price;
        assert!(fees[1] - fees[0] >= count * draw, "{fees:?}");
        assert!(fees[1] - fees[0] < (count + 1) * draw, "{fees:?}");
    }

    /// What `identity` holds in `transaction`.
    fn balance_in(fixture: &CardFixture, transaction: &Transaction) -> Credits {
        fixture
            .platform
            .drive
            .fetch_identity_balance(
                fixture.identity.id().to_buffer(),
                Some(transaction),
                PlatformVersion::latest(),
            )
            .expect("expected to read the balance")
            .expect("expected the identity")
    }

    /// A batch refused at an item pays the draw work of the creates before it, which is part of
    /// their inserts, and for no seed, since it asks the next block for none.
    #[tokio::test]
    async fn should_charge_a_refused_batch_for_draw_work_and_for_no_seed() {
        let schedule = &PlatformVersion::latest().fee_version.random_draw;
        let mut plain_schema = card_schema();
        plain_schema["properties"]["rarity"]
            .remove("generatedFrom")
            .expect("expected to remove the function");
        for refused in 0..3 {
            let mut paid = vec![];
            for (schema, proposing) in [
                (&plain_schema, false),
                (&card_schema(), false),
                (&card_schema(), true),
            ] {
                let mut fixture = CardFixture::with_card(schema.clone());
                let mut items = vec![];
                for number in 0..3 {
                    let mut card = CardFixture::card_data(None, None);
                    if number == refused {
                        // Longer than the schema of either type allows
                        card.insert("name".to_string(), Value::Text("a".repeat(33)));
                    }
                    items.push(fixture.create_transition(card, 900 + number).await);
                }
                let batch = in_one_batch(&fixture, items).await;
                let state = fixture.platform.state.load().as_ref().clone();
                let transaction = fixture.platform.drive.grove.start_transaction();
                let before = balance_in(&fixture, &transaction);
                let processed =
                    fixture.run_block(&[&batch], &state, &blocks()[1], &transaction, proposing);
                assert!(processed.random_requests().is_empty());
                let [StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                    actual_fees,
                    item_index,
                    ..
                }] = processed.execution_results().as_slice()
                else {
                    panic!(
                        "expected a paid refusal: {:?}",
                        processed.execution_results()
                    );
                };
                assert_eq!(*item_index, Some(refused as u32));
                assert_eq!(
                    before - balance_in(&fixture, &transaction),
                    actual_fees.total_base_fee()
                );
                paid.push(actual_fees.clone());
            }
            let [plain, drawing, proposed] = paid.as_slice() else {
                panic!("expected three refusals");
            };
            assert_eq!(drawing, proposed);
            let work = CardFixture::new()
                .contract
                .document_type_for_name("card")
                .expect("expected the card document type")
                .random_draw_work();
            let draws = refused * u64::from(work) * schedule.draw_processing_per_work;
            let more = drawing.processing_fee - plain.processing_fee;
            assert!(more >= draws, "{refused}: {drawing:?} over {plain:?}");
            assert!(
                more < schedule.seed_price,
                "{refused}: {drawing:?} over {plain:?}"
            );
            assert_eq!(drawing.storage_fee, plain.storage_fee, "{refused}");
        }
    }

    /// The budget of the signing key has to hold the seed of every create of a batch: one that
    /// holds one seed refuses a second create, and is debited with no seed then.
    #[tokio::test]
    async fn should_count_the_seeds_of_a_batch_against_the_budget_of_the_signing_key() {
        let platform_version = PlatformVersion::latest();
        let seed_price = platform_version.fee_version.random_draw.seed_price;
        let budget = seed_price + seed_price / 2;
        for (count, refused) in [(1, false), (2, true)] {
            let mut fixture = CardFixture::new();
            let (mut identity, signer, key) =
                setup_identity_without_adding_it(960, dash_to_credits!(1));
            identity.add_public_key(key.clone().with_limits(Some(budget), None));
            fixture
                .platform
                .drive
                .add_new_identity(
                    identity.clone(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add the identity");
            fixture.sign_as((identity, signer, key));
            let batch = batch_of(&mut fixture, count, 940).await;
            let state = fixture.platform.state.load().as_ref().clone();
            let transaction = fixture.platform.drive.grove.start_transaction();
            let before = balance_in(&fixture, &transaction);
            let processed = fixture.run_block(&[&batch], &state, &blocks()[1], &transaction, false);
            let paid = before - balance_in(&fixture, &transaction);
            let result = &processed.execution_results()[0];
            if refused {
                assert_matches!(
                    result,
                    StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::StateError(
                            StateError::IdentityPublicKeyBudgetExceededError(_)
                        ),
                        item_index: Some(1),
                        ..
                    }
                );
            } else {
                assert_success(result);
            }
            assert_eq!(paid < seed_price, refused, "{count}: {paid}");
            let left = fixture
                .platform
                .drive
                .fetch_identity_key_remaining_budget(
                    fixture.identity.id().to_buffer(),
                    fixture.key.id(),
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to read the budget");
            assert_eq!(left, Some(budget - paid), "{count}");
        }
    }

    /// An identity that can pay for one create and its seed, and for no second one: a single
    /// create is taken, and a batch of two is refused at its second item and pays for no seed.
    /// One that cannot pay for the seed creates nothing and pays nothing.
    #[tokio::test]
    async fn should_need_the_seed_price_before_a_create_is_executed() {
        let seed_price = PlatformVersion::latest().fee_version.random_draw.seed_price;
        for (credits, count, item_index) in [
            (seed_price + seed_price / 2, 1, None),
            (seed_price + seed_price / 2, 2, Some(1)),
            (seed_price - 1, 1, None),
            (seed_price - 1, 2, None),
        ] {
            let case = format!("{count} creates with {credits} credits");
            let mut fixture = CardFixture::new();
            let payer = setup_identity(&mut fixture.platform, 959, credits);
            fixture.sign_as(payer);
            let batch = batch_of(&mut fixture, count, 910).await;
            let state = fixture.platform.state.load().as_ref().clone();
            let transaction = fixture.platform.drive.grove.start_transaction();
            let processed = fixture.run_block(&[&batch], &state, &blocks()[1], &transaction, false);
            let left = balance_in(&fixture, &transaction);
            let checked = fixture.check_tx_results(&batch).await;
            let admitted = checked.iter().all(|(_, errors)| errors.is_empty());
            let result = &processed.execution_results()[0];
            if credits < seed_price {
                assert_matches!(
                    result,
                    StateTransitionExecutionResult::UnpaidConsensusError(
                        ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_))
                    ),
                    "{case}"
                );
                assert_eq!(left, credits, "{case}");
            } else if item_index.is_none() {
                assert_success(result);
                assert!(credits - left > seed_price, "{case}");
            } else {
                let StateTransitionExecutionResult::PaidConsensusError {
                    error:
                        ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(_)),
                    actual_fees,
                    item_index: refused,
                    ..
                } = result
                else {
                    panic!("{case}: {result:?}");
                };
                assert_eq!(*refused, item_index, "{case}");
                assert_eq!(credits - left, actual_fees.total_base_fee(), "{case}");
                assert!(credits - left < seed_price, "{case}");
            }
            assert_eq!(
                admitted,
                matches!(
                    result,
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                ),
                "{case}: {checked:?}"
            );
        }
    }

    /// The estimate, which is what the signer has to hold, covers what is charged, the seeds
    /// included.
    #[tokio::test]
    async fn should_estimate_at_least_what_creates_that_draw_are_charged() {
        let seed_price = PlatformVersion::latest().fee_version.random_draw.seed_price;
        for count in [1, 2, 5] {
            let mut fixture = CardFixture::new();
            let transition = batch_of(&mut fixture, count, 920).await;
            let state = fixture.platform.state.load().as_ref().clone();
            let transaction = fixture.platform.drive.grove.start_transaction();
            let before = balance_in(&fixture, &transaction);
            let processed =
                fixture.run_block(&[&transition], &state, &blocks()[1], &transaction, false);
            let [StateTransitionExecutionResult::SuccessfulExecution {
                estimated_fees: Some(estimated),
                fee_result: charged,
                ..
            }] = processed.execution_results().as_slice()
            else {
                panic!("{count}: {:?}", processed.execution_results());
            };
            assert_eq!(
                before - balance_in(&fixture, &transaction),
                charged.total_base_fee()
            );
            assert!(charged.processing_fee > count * seed_price, "{charged:?}");
            assert!(
                charged.processing_fee < (count + 1) * seed_price,
                "{charged:?}"
            );
            assert!(
                estimated.total_base_fee() >= charged.total_base_fee(),
                "{count}: {estimated:?} for {charged:?}"
            );
            for (result, errors) in fixture.check_tx_results(&transition).await {
                assert!(errors.is_empty(), "{count}: {errors:?}");
                if let Some(estimated) = result.fee_result {
                    assert!(
                        estimated.total_base_fee() >= charged.total_base_fee(),
                        "{count}: {estimated:?} for {charged:?}"
                    );
                }
            }
        }
    }

    /// The user fee increase raises what is metered and leaves the price of the seed as it is.
    #[tokio::test]
    async fn should_not_raise_the_seed_price_with_the_user_fee_increase() {
        let seed_price = PlatformVersion::latest().fee_version.random_draw.seed_price;
        for count in [1, 3] {
            let processing = {
                let mut fees = vec![];
                for increase in [0, 100] {
                    let mut fixture = CardFixture::new();
                    let mut transition = batch_of(&mut fixture, count, 930).await;
                    transition.set_user_fee_increase(increase);
                    transition
                        .sign_external(
                            &fixture.key,
                            &fixture.signer,
                            Some(|_, _| Ok(SecurityLevel::HIGH)),
                        )
                        .await
                        .expect("expected to sign the batch again");
                    let state = fixture.platform.state.load().as_ref().clone();
                    let transaction = fixture.platform.drive.grove.start_transaction();
                    let processed = fixture.run_block(
                        &[&transition],
                        &state,
                        &blocks()[1],
                        &transaction,
                        false,
                    );
                    assert_success(&processed.execution_results()[0]);
                    fees.push(processed.aggregated_fees().processing_fee);
                }
                fees
            };
            let metered = processing[0] - count * seed_price;
            assert_eq!(
                processing[1],
                2 * metered + count * seed_price,
                "{count}: {processing:?}"
            );
        }
    }
}
