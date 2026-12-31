//! End-to-end coverage of the charge for matching a document's texts against the patterns
//! of its document type (protocol version 16): a create, a replace and an indexOnly delete
//! pay for the bytes of each text times the size of the pattern it reaches, before anything
//! is matched, and a batch whose documents would be charged more than
//! `max_state_transition_pattern_match_fee` together is refused with nothing matched.

use super::*;

mod pattern_match_fee_tests {
    use super::*;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::types::execution_operation::ValidationOperation;
    use crate::execution::types::state_transition_execution_context::{
        StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
    };
    use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
    use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
    use crate::execution::validation::state_transition::ValidationMode;
    use crate::platform_types::platform::PlatformRef;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::document::Document;
    use dpp::fee::fee_result::FeeResult;
    use dpp::fee::Credits;
    use dpp::identifier::Identifier;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, SecurityLevel};
    use dpp::platform_value::platform_value;
    use dpp::prelude::{DataContract, IdentityNonce};
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionMutRef;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::{DefaultForPlatformVersion, LATEST_VERSION};
    use drive::state_transition_action::StateTransitionAction;
    use drive::util::storage_flags::StorageFlags;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;

    /// 3 steps and a class: 100 + 3 * 8 + 8 credits for a byte of text.
    const LOWERCASE: &str = "^[a-z]*$";
    const LOWERCASE_BYTE: u64 = 132;
    /// Lowercase text of any length, written with 800 copies of an optional class: 2,403
    /// steps and 801 classes, 25,732 credits for a byte of text. It compiles within the
    /// size a contract's patterns may take.
    const MANY_COPIES: &str = "^[a-z]*(?:[a-z]?){800}$";
    const MANY_COPIES_BYTE: u64 = 100 + 2_403 * 8 + 801 * 8;
    const INSUFFICIENT_BALANCE: u32 = 40210;

    /// A `note`: `checked` is matched against a pattern and `free` against none, and both
    /// take the same texts, so two notes holding the same two texts the other way round are
    /// stored in as many bytes.
    fn note_schema() -> Value {
        platform_value!({
            "type": "object",
            "properties": {
                "checked": {
                    "type": "string", "pattern": LOWERCASE, "maxLength": 2000, "position": 0,
                },
                "free": { "type": "string", "maxLength": 2000, "position": 1 },
            },
            "required": ["checked", "free"],
            "additionalProperties": false
        })
    }

    /// A `page`: one text matched against a pattern of many copies.
    fn page_schema() -> Value {
        platform_value!({
            "type": "object",
            "properties": {
                "body": {
                    "type": "string", "pattern": MANY_COPIES, "maxLength": 5120, "position": 0,
                },
            },
            "required": ["body"],
            "additionalProperties": false
        })
    }

    /// A `claim`: a create whose `label` matches the pattern of many copies joins a contest.
    fn claim_schema() -> Value {
        platform_value!({
            "type": "object",
            "properties": {
                "label": { "type": "string", "minLength": 1, "maxLength": 63, "position": 0 },
            },
            "required": ["label"],
            "documentsMutable": false,
            "canBeDeleted": false,
            "indices": [{
                "name": "byLabel",
                "properties": [{ "label": "asc" }],
                "unique": true,
                "contested": {
                    "fieldMatches": [{ "field": "label", "regexPattern": MANY_COPIES }],
                    "resolution": 0,
                },
            }],
            "additionalProperties": false
        })
    }

    /// An indexOnly `tag`, whose delete names its entry by a `name` checked against the
    /// pattern of many copies.
    fn tag_schema() -> Value {
        platform_value!({
            "type": "object",
            "indexOnly": true,
            "documentsMutable": false,
            "indices": [
                { "name": "byName", "properties": [{ "name": "asc" }], "terminal": "$ownerId" }
            ],
            "properties": {
                "name": {
                    "type": "string", "pattern": MANY_COPIES, "maxLength": 63, "position": 0,
                },
            },
            "required": ["name"],
            "additionalProperties": false
        })
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_string())
    }

    /// A text of `bytes` bytes, which the pattern of many copies matches.
    fn lowercase_text(bytes: usize) -> String {
        "a".repeat(bytes)
    }

    /// One identity and one contract holding the types above.
    struct Fixture {
        platform: TempPlatform<MockCoreRPCLike>,
        platform_version: &'static PlatformVersion,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        identity: Identity,
        contract: DataContract,
        next_nonce: IdentityNonce,
    }

    impl Fixture {
        fn new() -> Self {
            Self::new_at(PlatformVersion::latest())
        }

        /// The fixture on a platform at `platform_version`, which checks and processes
        /// with it.
        fn new_at(platform_version: &'static PlatformVersion) -> Self {
            Self::with_balance(platform_version, dash_to_credits!(2))
        }

        /// The same, its identity holding `balance` credits.
        fn with_balance(platform_version: &'static PlatformVersion, balance: Credits) -> Self {
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) = setup_identity(&mut platform, 961, balance);
            let mut contract = get_data_contract_fixture(
                Some(identity.id()),
                0,
                platform_version.protocol_version,
            )
            .data_contract_owned();
            // The first two declare nothing a protocol version before the latest refuses
            let latest = platform_version.protocol_version == LATEST_VERSION;
            let schemas = [
                ("note", note_schema()),
                ("page", page_schema()),
                ("claim", claim_schema()),
                ("tag", tag_schema()),
            ];
            for (name, schema) in schemas.into_iter().take(if latest { 4 } else { 2 }) {
                contract
                    .set_document_schema(name, schema, true, &mut Vec::new(), platform_version)
                    .unwrap_or_else(|e| panic!("expected to add the {name} document type: {e}"));
            }
            // Registration through a transition holds a contract's patterns to a bound: the
            // types above stay within it
            let registered: BTreeMap<String, Value> = contract
                .document_schemas()
                .into_iter()
                .map(|(name, schema)| (name, schema.clone()))
                .collect();
            let patterns = DataContract::validate_schema_patterns(
                &registered,
                contract.schema_defs(),
                platform_version,
            )
            .expect("expected the pattern rule to run");
            assert!(patterns.is_valid(), "{:?}", patterns.errors);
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
                platform_version,
                signer,
                key,
                identity,
                contract,
                next_nonce: 1,
            }
        }

        /// A create transition for a document of `type_name` holding exactly `properties`,
        /// and the document.
        async fn create_transition(
            &mut self,
            type_name: &str,
            properties: Value,
            seed: u64,
        ) -> (Document, StateTransition) {
            let platform_version = self.platform_version;
            let document_type = self
                .contract
                .document_type_for_name(type_name)
                .expect("expected the document type");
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
            let properties = properties
                .into_btree_string_map()
                .expect("the properties are a map");
            *document.properties_mut() = properties.clone();
            let transition = BatchTransition::new_document_creation_transition_from_document(
                document.clone(),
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
            (document, self.send_as_given(transition, properties).await)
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

        /// One batch of the items of `first` and `second`, signed again.
        async fn batch_of(
            &self,
            mut first: StateTransition,
            second: StateTransition,
        ) -> StateTransition {
            let (
                StateTransition::Batch(BatchTransition::V1(items)),
                StateTransition::Batch(BatchTransition::V1(others)),
            ) = (&mut first, second)
            else {
                panic!("expected two batches of version 1");
            };
            items.transitions.extend(others.transitions);
            first
                .sign_external(
                    &self.key,
                    &self.signer,
                    Some(|_, _| Ok(SecurityLevel::HIGH)),
                )
                .await
                .expect("expected to sign the batch");
            first
        }

        fn process(&self, transition: &StateTransition) -> StateTransitionExecutionResult {
            let platform_version = self.platform_version;
            let platform_state = self.platform.state.load();
            let serialized = transition
                .serialize_to_bytes()
                .expect("expected the transition to serialize");
            let transaction = self.platform.drive.grove.start_transaction();
            let processing_result = self
                .platform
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
                .expect("expected to process the state transition");
            self.platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit the transaction");
            processing_result.into_execution_results().remove(0)
        }

        /// The error codes of check tx's first check of `transition`, and the fee it
        /// estimates.
        fn check_tx(&self, transition: &StateTransition) -> (Vec<u32>, Option<FeeResult>) {
            self.check_tx_at(transition, CheckTxLevel::FirstTimeCheck)
        }

        /// The same of the check at `level`.
        fn check_tx_at(
            &self,
            transition: &StateTransition,
            level: CheckTxLevel,
        ) -> (Vec<u32>, Option<FeeResult>) {
            let raw = transition
                .serialize_to_bytes()
                .expect("expected the transition to serialize");
            let state = self.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &self.platform.drive,
                state: &state,
                config: &self.platform.config,
                core_rpc: &self.platform.core_rpc,
            };
            let result = self
                .platform
                .check_tx(&raw, level, &platform_ref, self.platform_version)
                .expect("expected to check the transaction");
            let codes = result.errors.iter().map(|error| error.code()).collect();
            (codes, result.data.and_then(|checked| checked.fee_result))
        }

        fn stored_of(&self, type_name: &str) -> Vec<Document> {
            let platform_version = self.platform_version;
            let query = DriveDocumentQuery::from_sql_expr(
                &format!("select * from {type_name}"),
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

    fn paid_fees(result: StateTransitionExecutionResult) -> FeeResult {
        match result {
            StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => fee_result,
            other => panic!("expected a successful execution, got {other:?}"),
        }
    }

    /// Expects `result` to be the paid refusal of a transition whose documents would be
    /// charged more than one transition may be, at a document of `document_type`.
    fn expect_limit_refusal(result: StateTransitionExecutionResult, document_type: &str) {
        let limit = PlatformVersion::latest()
            .system_limits
            .max_state_transition_pattern_match_fee
            .expect("expected the latest protocol version to limit the charge");
        let StateTransitionExecutionResult::PaidConsensusError {
            error, actual_fees, ..
        } = result
        else {
            panic!("expected a paid consensus error, got {result:?}");
        };
        assert_eq!(error.code(), 10436);
        assert_matches!(
            error,
            ConsensusError::BasicError(BasicError::DocumentPatternMatchFeeLimitExceededError(e))
                if e.document_type_name() == document_type && e.max_fee() == limit
        );
        // Nothing was matched, so the refusal pays for no matching: what it pays is the
        // refusal's own, of which hashing the signed bytes of the largest transition is
        // about 5,000,000 credits
        assert!(
            actual_fees.processing_fee < limit / 5,
            "the refusal paid {} credits of processing",
            actual_fees.processing_fee
        );
    }

    /// The limit and the prices the tests below are written against.
    #[test]
    fn should_charge_pattern_matching_at_the_prices_of_the_latest_version() {
        let platform_version = PlatformVersion::latest();
        assert_eq!(
            platform_version
                .system_limits
                .max_state_transition_pattern_match_fee,
            Some(50_000_000)
        );
        let fees = &platform_version.fee_version.document_validation;
        assert_eq!(fees.pattern_match_credits_per_text_byte, 100);
        assert_eq!(fees.pattern_match_credits_per_step_byte, 8);
        assert_eq!(fees.pattern_match_credits_per_class_byte, 8);
        for earlier in 1..platform_version.protocol_version {
            let earlier = PlatformVersion::get(earlier).expect("expected the protocol version");
            assert_eq!(
                earlier
                    .dpp
                    .contract_versions
                    .methods
                    .document_pattern_match_fee,
                None
            );
            assert_eq!(
                earlier.system_limits.max_state_transition_pattern_match_fee,
                None
            );
        }
    }

    /// The fee check tx estimates for a note holding these two texts, and the fees a block
    /// charges it, as the first document of a new platform: the same state every time.
    async fn first_note_fees(checked: &str, free: &str) -> (FeeResult, FeeResult) {
        let mut fixture = Fixture::new();
        let (_, create) = fixture
            .create_transition(
                "note",
                platform_value!({ "checked": checked, "free": free }),
                1,
            )
            .await;
        let (codes, estimate) = fixture.check_tx(&create);
        assert_eq!(codes, Vec::<u32>::new());
        let fees = paid_fees(fixture.process(&create));
        assert_eq!(fixture.stored_of("note").len(), 1);
        (estimate.expect("expected a fee estimate"), fees)
    }

    /// Two notes holding the same two texts the other way round are stored in the same
    /// bytes, so they pay the same for everything but the matching: the one whose long text
    /// is matched against the pattern pays more by the difference in bytes, at the price of
    /// a byte against that pattern, in a block and in check tx's estimate.
    #[tokio::test]
    async fn should_charge_a_create_for_the_bytes_it_has_matched_against_a_pattern() {
        let long = "a".repeat(1500);
        let (long_estimate, long_fees) = first_note_fees(&long, "b").await;
        let (short_estimate, short_fees) = first_note_fees("b", &long).await;
        let difference = 1499 * LOWERCASE_BYTE;

        assert_eq!(
            long_estimate.processing_fee - short_estimate.processing_fee,
            difference
        );
        assert_eq!(long_fees.storage_fee, short_fees.storage_fee);
        assert_eq!(
            long_fees.processing_fee - short_fees.processing_fee,
            difference
        );
    }

    /// A text the pattern refuses is charged like one it admits: the charge is made before
    /// the text is matched, and the refusal pays it.
    #[tokio::test]
    async fn should_charge_a_refused_create_for_the_matching_too() {
        let mut fixture = Fixture::new();
        let (_, short) = fixture
            .create_transition("note", platform_value!({ "checked": "B", "free": "b" }), 3)
            .await;
        let (_, long) = fixture
            .create_transition(
                "note",
                platform_value!({ "checked": "B".repeat(1500), "free": "b" }),
                4,
            )
            .await;
        let fees_of = |result| match result {
            StateTransitionExecutionResult::PaidConsensusError {
                error, actual_fees, ..
            } => {
                assert_matches!(
                    error,
                    ConsensusError::BasicError(BasicError::JsonSchemaError(_))
                );
                actual_fees
            }
            other => panic!("expected a paid consensus error, got {other:?}"),
        };
        let short_fees = fees_of(fixture.process(&short));
        let long_fees = fees_of(fixture.process(&long));
        // The longer transition also pays for its own bytes, so at least the matching
        assert!(long_fees.processing_fee - short_fees.processing_fee >= 1499 * LOWERCASE_BYTE);
        assert!(fixture.stored_of("note").is_empty());
    }

    /// A page under the limit is stored, and pays for its matching in full.
    #[tokio::test]
    async fn should_accept_a_create_charged_less_than_the_limit() {
        let mut fixture = Fixture::new();
        let body = lowercase_text(1500);
        let (_, create) = fixture
            .create_transition("page", platform_value!({ "body": body }), 5)
            .await;
        assert_eq!(fixture.check_tx(&create).0, Vec::<u32>::new());
        let fees = paid_fees(fixture.process(&create));
        assert!(fees.processing_fee > 1501 * MANY_COPIES_BYTE);
        assert_eq!(fixture.stored_of("page").len(), 1);
    }

    /// Check tx counts the charge in what it holds the signer's balance to. Two notes
    /// holding the same two texts the other way round cost the same but for the matching,
    /// so a signer holding what the one with the short matched text costs, and half the
    /// difference more, gets that one into the mempool and not the other.
    #[tokio::test]
    async fn should_keep_a_signer_who_cannot_pay_for_the_matching_out_of_the_mempool() {
        let long = "a".repeat(1500);
        let long_checked = platform_value!({ "checked": long.clone(), "free": "b" });
        let short_checked = platform_value!({ "checked": "b", "free": long });
        let (estimate, _) = first_note_fees("b", &"a".repeat(1500)).await;
        let balance = estimate.total_base_fee() + 1499 * LOWERCASE_BYTE / 2;

        let mut poor = Fixture::with_balance(PlatformVersion::latest(), balance);
        let (_, create) = poor.create_transition("note", short_checked, 1).await;
        assert_eq!(poor.check_tx(&create).0, Vec::<u32>::new());

        let mut poor = Fixture::with_balance(PlatformVersion::latest(), balance);
        let (_, create) = poor.create_transition("note", long_checked, 1).await;
        assert_eq!(poor.check_tx(&create).0, vec![INSUFFICIENT_BALANCE]);
    }

    /// A page whose one text would be charged more than a batch may be is refused, in check
    /// tx and in a block, where it pays for the refusal and not for the matching: nothing
    /// is matched.
    #[tokio::test]
    async fn should_refuse_a_create_charged_more_than_the_limit() {
        let mut fixture = Fixture::new();
        let body = lowercase_text(5120);
        assert!(5121 * MANY_COPIES_BYTE > 50_000_000);
        let (_, create) = fixture
            .create_transition("page", platform_value!({ "body": body }), 6)
            .await;
        assert_eq!(fixture.check_tx(&create).0, vec![10436]);
        expect_limit_refusal(fixture.process(&create), "page");
        assert!(fixture.stored_of("page").is_empty());
    }

    /// The limit is the transition's, though a batch of several items is judged one item at
    /// a time: two pages each within it are refused together, at the second, in check tx, in
    /// its recheck and in a block, which keeps neither.
    #[tokio::test]
    async fn should_hold_the_items_of_a_batch_to_the_limit_together() {
        let mut fixture = Fixture::new();
        assert!(1501 * MANY_COPIES_BYTE < 50_000_000);
        assert!(2 * 1501 * MANY_COPIES_BYTE > 50_000_000);
        let page = platform_value!({ "body": lowercase_text(1500) });
        let (_, first) = fixture.create_transition("page", page.clone(), 21).await;
        let (_, second) = fixture.create_transition("page", page, 22).await;
        let batch = fixture.batch_of(first, second).await;
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            assert_eq!(fixture.check_tx_at(&batch, level).0, vec![10436]);
        }
        let result = fixture.process(&batch);
        assert_matches!(
            &result,
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(
                    BasicError::DocumentPatternMatchFeeLimitExceededError(_)
                ),
                item_index: Some(1),
                ..
            }
        );
        assert!(fixture.stored_of("page").is_empty());
    }

    /// Two smaller pages in one batch stay within the limit, and each pays for its matching.
    #[tokio::test]
    async fn should_accept_a_batch_whose_items_stay_within_the_limit_together() {
        let mut fixture = Fixture::new();
        assert!(2 * 901 * MANY_COPIES_BYTE < 50_000_000);
        let page = platform_value!({ "body": lowercase_text(900) });
        let (_, first) = fixture.create_transition("page", page.clone(), 23).await;
        let (_, second) = fixture.create_transition("page", page, 24).await;
        let batch = fixture.batch_of(first, second).await;
        let (_, estimate) = fixture.check_tx_at(&batch, CheckTxLevel::Recheck);
        let estimate = estimate.expect("expected a fee estimate");
        assert!(estimate.processing_fee > 2 * 901 * MANY_COPIES_BYTE);
        let fees = paid_fees(fixture.process(&batch));
        assert!(fees.processing_fee > 2 * 901 * MANY_COPIES_BYTE);
        assert_eq!(fixture.stored_of("page").len(), 2);
    }

    /// A recheck runs no advanced structure validation and still counts the charge: a write
    /// waiting in the mempool leaves it once its signer can pay for all but the matching.
    /// Alone, and as an item of a batch.
    #[tokio::test]
    async fn should_count_the_matching_on_a_recheck() {
        let long = "a".repeat(1500);
        let long_checked = platform_value!({ "checked": long.clone(), "free": "b" });
        let short_checked = platform_value!({ "checked": "b", "free": long });
        let difference = 1499 * LOWERCASE_BYTE;
        for batched in [false, true] {
            // The fee and the errors of a recheck of the note, for a signer holding `balance`
            let recheck = async |note: &Value, balance: Credits| {
                let mut fixture = Fixture::with_balance(PlatformVersion::latest(), balance);
                let (_, create) = fixture.create_transition("note", note.clone(), 1).await;
                let create = if batched {
                    let other = platform_value!({ "checked": "c", "free": "c" });
                    let (_, other) = fixture.create_transition("note", other, 2).await;
                    fixture.batch_of(create, other).await
                } else {
                    create
                };
                fixture.check_tx_at(&create, CheckTxLevel::Recheck)
            };
            let rich = dash_to_credits!(2);
            let (codes, short_fee) = recheck(&short_checked, rich).await;
            assert_eq!(codes, Vec::<u32>::new());
            let (codes, long_fee) = recheck(&long_checked, rich).await;
            assert_eq!(codes, Vec::<u32>::new());
            let short_fee = short_fee.expect("expected a fee").total_base_fee();
            let long_fee = long_fee.expect("expected a fee").total_base_fee();
            assert_eq!(long_fee - short_fee, difference, "batched: {batched}");

            // What the note with the short matched text needs, and half the difference more.
            // A batch also has to be able to pay for its refusal, which is less
            let balance = short_fee + difference / 2;
            assert_eq!(
                recheck(&short_checked, balance).await.0,
                Vec::<u32>::new(),
                "batched: {batched}"
            );
            assert_eq!(
                recheck(&long_checked, balance).await.0,
                vec![INSUFFICIENT_BALANCE],
                "batched: {batched}"
            );
        }
    }

    /// For a key bound to a contract group the transformer reads the memberships of the
    /// document's contract. The refusal at the limit bills that read, once, as every other
    /// refusal of the step does.
    #[tokio::test]
    async fn should_bill_the_group_memberships_read_for_a_create_refused_at_the_limit() {
        let platform_version = PlatformVersion::latest();
        let mut fixture = Fixture::new();
        let page = platform_value!({ "body": lowercase_text(5120) });
        let (_, create) = fixture.create_transition("page", page, 25).await;
        let StateTransition::Batch(batch) = &create else {
            panic!("expected a batch transition");
        };
        let mut key = fixture.key.clone();
        let IdentityPublicKey::V0(bound) = &mut key else {
            panic!("expected a version 0 key");
        };
        bound.contract_bounds = Some(ContractBounds::ContractGroup {
            id: Identifier::from([0x61; 32]),
        });
        let mut signer = fixture.identity.clone().into_partial_identity_info();
        signer.loaded_public_keys.insert(key.id(), key);

        let state = fixture.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &fixture.platform.drive,
            state: &state,
            config: &fixture.platform.config,
            core_rpc: &fixture.platform.core_rpc,
        };
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("expected a context");
        let action = batch
            .transform_into_action_for_signer(
                &platform_ref,
                &BlockInfo::default(),
                &None,
                Some(&signer),
                ValidationMode::Validator,
                &mut context,
                None,
            )
            .expect("expected the transformer to run")
            .into_data()
            .expect("expected an action");
        let StateTransitionAction::BatchAction(batch_action) = &action else {
            panic!("expected a batch action");
        };
        let memberships = batch_action
            .contract_group_memberships(&fixture.contract.id())
            .expect("expected the memberships of the contract")
            .fee
            .clone();

        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)
                .expect("expected a context");
        let result = batch
            .validate_advanced_structure_from_state(
                &BlockInfo::default(),
                fixture.platform.config.network,
                &action,
                Some(&signer),
                &mut context,
                platform_version,
            )
            .expect("expected the validation to run");
        let codes: Vec<u32> = result.errors.iter().map(|error| error.code()).collect();
        assert_eq!(codes, vec![10436]);
        let [ValidationOperation::PrecalculatedOperation(billed)] = context.operations_slice()
        else {
            panic!("expected one charge, got {:?}", context.operations_slice());
        };
        assert_eq!(billed, &memberships);
    }

    /// A replace is charged, and held to the limit, like a create.
    #[tokio::test]
    async fn should_refuse_a_replace_charged_more_than_the_limit() {
        let platform_version = PlatformVersion::latest();
        let mut fixture = Fixture::new();
        let (page, create) = fixture
            .create_transition("page", platform_value!({ "body": "a" }), 7)
            .await;
        paid_fees(fixture.process(&create));

        let mut replacement = page.clone();
        replacement.set("body", text(&lowercase_text(5120)));
        replacement
            .increment_revision()
            .expect("expected the revision to increment");
        let properties = replacement.properties().clone();
        let page_type = fixture
            .contract
            .document_type_for_name("page")
            .expect("expected the page document type");
        let replace = BatchTransition::new_document_replacement_transition_from_document(
            replacement,
            page_type,
            &fixture.key,
            fixture.next_nonce,
            0,
            None,
            &fixture.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the replace transition");
        fixture.next_nonce += 1;
        let replace = fixture.send_as_given(replace, properties).await;

        assert_eq!(fixture.check_tx(&replace).0, vec![10436]);
        expect_limit_refusal(fixture.process(&replace), "page");
        let stored = fixture.stored_of("page");
        assert_eq!(stored[0].properties().get("body"), Some(&text("a")));
    }

    /// An indexOnly delete names its entry by values checked against the type, so it is
    /// charged, and held to the limit, for them. The text is longer than the type admits:
    /// the charge is counted before the document is checked, so the limit refuses it first.
    #[tokio::test]
    async fn should_refuse_an_index_only_delete_charged_more_than_the_limit() {
        let platform_version = PlatformVersion::latest();
        let mut fixture = Fixture::new();
        let (tag, create) = fixture
            .create_transition("tag", platform_value!({ "name": "a" }), 8)
            .await;
        paid_fees(fixture.process(&create));

        let tag_type = fixture
            .contract
            .document_type_for_name("tag")
            .expect("expected the tag document type");
        let delete = BatchTransition::new_document_deletion_transition_from_document(
            tag,
            tag_type,
            &fixture.key,
            fixture.next_nonce,
            0,
            None,
            &fixture.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected the delete transition");
        fixture.next_nonce += 1;
        let name = BTreeMap::from([("name".to_string(), text(&lowercase_text(5120)))]);
        let delete = fixture.send_as_given(delete, name).await;

        assert_eq!(fixture.check_tx(&delete).0, vec![10436]);
        expect_limit_refusal(fixture.process(&delete), "tag");
    }

    /// The contest a create joins is looked for before the sizes of its values are checked,
    /// so the text matched against a contested index's pattern can be nearly as long as the
    /// transition. It is charged for all the same, and such a create is refused at the
    /// limit with nothing matched.
    #[tokio::test]
    async fn should_refuse_a_create_whose_contested_index_match_is_charged_more_than_the_limit() {
        let mut fixture = Fixture::new();
        // Built with a label the index does not contest, so the create states no contest
        let (_, create) = fixture
            .create_transition("claim", platform_value!({ "label": "B" }), 9)
            .await;
        let label = BTreeMap::from([("label".to_string(), text(&lowercase_text(60_000)))]);
        let create = fixture.send_as_given(create, label).await;

        assert_eq!(fixture.check_tx(&create).0, vec![10436]);
        expect_limit_refusal(fixture.process(&create), "claim");
        assert!(fixture.stored_of("claim").is_empty());
    }

    /// Protocol version 15 runs none of this: the page the latest version refuses for its
    /// charge is stored there, and pays nothing for the matching.
    #[tokio::test]
    async fn should_neither_charge_nor_limit_pattern_matching_at_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut fixture = Fixture::new_at(platform_version);
        let (_, create) = fixture
            .create_transition(
                "page",
                platform_value!({ "body": lowercase_text(5120) }),
                10,
            )
            .await;
        assert_eq!(fixture.check_tx(&create).0, Vec::<u32>::new());
        let fees = paid_fees(fixture.process(&create));
        // The text alone would be charged 132,000,000 credits
        assert!(fees.processing_fee < 50_000_000);
        assert_eq!(fixture.stored_of("page").len(), 1);
    }
}
