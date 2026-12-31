//! End-to-end coverage of the charge for the list elements the rules of a document type look
//! through (protocol version 16): every `contains` of a rule that judges a write is charged
//! for the elements of the array it names, before the rule is judged, on a create, a
//! replace, a transfer and a delete, in the document's own lists and in those of a document
//! it refers to.

use super::*;

mod rule_list_fee_tests {
    use super::*;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::types::execution_operation::ValidationOperation;
    use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
    use crate::execution::validation::state_transition::check_tx_verification::v0::{
        next_block_info, reserve_unvalidated_state_work,
    };
    use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
    use crate::execution::validation::state_transition::ValidationMode;
    use crate::platform_types::platform::PlatformRef;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::document::{Document, DocumentV0Setters};
    use dpp::fee::fee_result::FeeResult;
    use dpp::fee::Credits;
    use dpp::identifier::Identifier;
    use dpp::identity::{Identity, IdentityPublicKey, SecurityLevel};
    use dpp::platform_value::platform_value;
    use dpp::prelude::{DataContract, IdentityNonce};
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionMutRef;
    use dpp::state_transition::StateTransition;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::DefaultForPlatformVersion;
    use drive::util::storage_flags::StorageFlags;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;

    /// The price of one list element a rule may look through.
    const ELEMENT: u64 = 100;
    const INSUFFICIENT_BALANCE: u32 = 40210;

    fn labels(position: u64) -> Value {
        platform_value!({
            "type": "array",
            "maxItems": 64,
            "items": { "type": "string", "maxLength": 4 },
            "position": position
        })
    }

    fn identifiers(position: u64) -> Value {
        platform_value!({
            "type": "array",
            "maxItems": 64,
            "items": {
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier"
            },
            "position": position
        })
    }

    /// A `group`: two lists of labels and two of identifiers, of which the rules look in
    /// `ruled` and `members` and never in `free` and `spare`. Two groups holding the same
    /// lists the other way round are stored in as many bytes.
    ///
    /// * `plain` looks in `ruled` twice (two `contains`), the second never reached when the
    ///   first finds its label.
    /// * `ownerListed` looks in `members` once, and reads the owner, so a transfer judges it.
    /// * `notPinned`, of `deleteConstraints`, looks in `ruled` once.
    fn group_schema() -> Value {
        platform_value!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "transferable": 1,
            "properties": {
                "ruled": labels(0),
                "free": labels(1),
                "members": identifiers(2),
                "spare": identifiers(3),
                "tier": { "type": "integer", "minimum": 0, "maximum": 9, "position": 4 }
            },
            "required": ["ruled", "free", "members", "spare", "tier"],
            "propertyConstraints": {
                "ownerListed": { "contains": ["members", "$ownerId"] },
                "plain": {
                    "not": {
                        "anyOf": [
                            { "contains": ["ruled", { "const": "used" }] },
                            { "contains": ["ruled", { "const": "aged" }] }
                        ]
                    }
                }
            },
            "deleteConstraints": {
                "notPinned": { "not": { "contains": ["ruled", { "const": "pins" }] } }
            },
            "additionalProperties": false
        })
    }

    /// A `poll` anyone may refer to, with a list of `voters` and a `spare` one no rule reads.
    fn poll_schema() -> Value {
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": {
                "voters": identifiers(0),
                "spare": identifiers(1)
            },
            "required": ["voters", "spare"],
            "additionalProperties": false
        })
    }

    /// A `vote` on a poll, which only an identity among the poll's `voters` may cast: the
    /// rule looks in the list of the document the vote refers to.
    fn vote_schema() -> Value {
        platform_value!({
            "type": "object",
            "documentsMutable": true,
            "canBeDeleted": true,
            "properties": {
                "pollId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": { "type": "deletableDocument", "documentType": "poll" },
                    "position": 0
                },
                "choice": { "type": "integer", "minimum": 0, "maximum": 9, "position": 1 }
            },
            "required": ["pollId", "choice"],
            "propertyConstraints": {
                "voterListed": {
                    "contains": [{ "referenced": ["pollId", "voters"] }, "$ownerId"]
                }
            },
            "additionalProperties": false
        })
    }

    /// A `card` with two lists of labels, whose `tier` freezes once the stored `ruled` list
    /// holds a label: the condition of its `immutable` entry looks in that list once.
    fn card_schema() -> Value {
        platform_value!({
            "type": "object",
            "documentsMutable": true,
            "properties": {
                "ruled": labels(0),
                "free": labels(1),
                "tier": { "type": "integer", "minimum": 0, "maximum": 9, "position": 2 },
                "note": { "type": "integer", "minimum": 0, "maximum": 9, "position": 3 }
            },
            "required": ["ruled", "free", "tier"],
            "immutable": [
                { "property": "tier", "when": { "contains": ["$old.ruled", { "const": "used" }] } }
            ],
            "additionalProperties": false
        })
    }

    /// A `pass` with two lists of labels, whose permissions (protocol version 16) let anyone
    /// create one unless its `ruled` list holds a label, looking in that list once, and let
    /// the contract's owner delete one by a condition looking in it twice.
    fn pass_schema() -> Value {
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "canBeDeleted": true,
            "properties": { "ruled": labels(0), "free": labels(1) },
            "required": ["ruled", "free"],
            "permissions": {
                "anyoneCreates": {
                    "roles": "$authenticated",
                    "actions": ["create"],
                    "fields": ["*"],
                    "when": { "not": { "contains": ["ruled", { "const": "used" }] } }
                },
                "contractOwnerDeletes": {
                    "roles": "$contractOwner",
                    "actions": ["delete"],
                    "when": {
                        "not": {
                            "anyOf": [
                                { "contains": ["ruled", { "const": "pins" }] },
                                { "contains": ["ruled", { "const": "aged" }] }
                            ]
                        }
                    }
                }
            },
            "additionalProperties": false
        })
    }

    /// A `sheet` whose permission conditions look through `ruled`: `anyoneCreates` and
    /// `anyoneSetsTier` once, `anyoneNotes`, which grants a create and a replace but covers
    /// `note` alone, twice, and `ownerReprices`, which decides on the listing of a listed
    /// sheet its owner replaces, three times.
    fn sheet_schema() -> Value {
        let looks = |times: usize| {
            let conditions: Vec<Value> = (0..times)
                .map(|label| {
                    platform_value!({ "contains": ["ruled", { "const": format!("no{label}") }] })
                })
                .collect();
            match conditions.as_slice() {
                [one] => platform_value!({ "not": one.clone() }),
                _ => platform_value!({ "not": { "anyOf": conditions } }),
            }
        };
        platform_value!({
            "type": "object",
            "documentsMutable": true,
            "transferable": 1,
            "tradeMode": 1,
            "properties": {
                "ruled": labels(0),
                "free": labels(1),
                "tier": { "type": "integer", "minimum": 0, "maximum": 9, "position": 2 },
                "note": { "type": "integer", "minimum": 0, "maximum": 9, "position": 3 }
            },
            "required": ["ruled", "free", "tier"],
            "permissions": {
                "anyoneCreates": {
                    "roles": "$authenticated", "actions": ["create"], "fields": ["*"],
                    "when": looks(1)
                },
                "anyoneNotes": {
                    "roles": "$authenticated", "actions": ["create", "replace"],
                    "fields": ["note"], "when": looks(2)
                },
                "anyoneSetsTier": {
                    "roles": "$authenticated", "actions": ["replace"], "fields": ["tier"],
                    "when": looks(1)
                },
                "ownerReprices": {
                    "roles": "$owner", "actions": ["update_price"], "when": looks(3)
                }
            },
            "additionalProperties": false
        })
    }

    /// `count` labels of four bytes, none of which a rule looks for.
    fn plain_labels(count: usize) -> Value {
        Value::Array(
            (0..count)
                .map(|label| Value::Text(format!("l{label:03}")))
                .collect(),
        )
    }

    /// `first`, then identifiers no identity holds, `count` in all.
    fn identifier_list(first: &[Identifier], count: usize) -> Value {
        Value::Array(
            first
                .iter()
                .map(|id| Value::Identifier(id.to_buffer()))
                .chain(
                    (first.len()..count).map(|filler| Value::Identifier([filler as u8 + 100; 32])),
                )
                .collect(),
        )
    }

    /// One identity, another to transfer to, and one contract holding the types above.
    struct Fixture {
        platform: TempPlatform<MockCoreRPCLike>,
        platform_version: &'static PlatformVersion,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        identity: Identity,
        other: Identity,
        contract: DataContract,
        next_nonce: IdentityNonce,
    }

    impl Fixture {
        fn new() -> Self {
            Self::with_balance(PlatformVersion::latest(), dash_to_credits!(2))
        }

        /// The fixture on a platform at `platform_version`, which checks and processes with
        /// it, its identity holding `balance` credits.
        fn with_balance(platform_version: &'static PlatformVersion, balance: Credits) -> Self {
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_initial_state_structure();
            let (identity, signer, key) = setup_identity(&mut platform, 971, balance);
            let (other, _, _) = setup_identity(&mut platform, 972, dash_to_credits!(1));
            let mut contract = get_data_contract_fixture(
                Some(identity.id()),
                0,
                platform_version.protocol_version,
            )
            .data_contract_owned();
            let mut schemas = vec![
                ("group", group_schema()),
                ("poll", poll_schema()),
                ("vote", vote_schema()),
                ("card", card_schema()),
            ];
            // Permissions exist from protocol version 16
            if platform_version.protocol_version >= 16 {
                schemas.push(("pass", pass_schema()));
                schemas.push(("sheet", sheet_schema()));
            }
            for (name, schema) in schemas {
                contract
                    .set_document_schema(name, schema, true, &mut Vec::new(), platform_version)
                    .unwrap_or_else(|e| panic!("expected to add the {name} document type: {e}"));
            }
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
                other,
                contract,
                next_nonce: 1,
            }
        }

        /// A group whose rules look through `ruled` labels and `members` identifiers, its
        /// two other lists holding `free` and `spare`: the owner and the identity it may be
        /// transferred to are among the members.
        fn group(&self, ruled: usize, free: usize, members: usize, spare: usize) -> Value {
            let listed = [self.identity.id(), self.other.id()];
            platform_value!({
                "ruled": plain_labels(ruled),
                "free": plain_labels(free),
                "members": identifier_list(&listed, members),
                "spare": identifier_list(&[], spare),
                "tier": 1u8,
            })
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
            let mut transition = BatchTransition::new_document_creation_transition_from_document(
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
            // The data exactly as given, signed again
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
                    .expect("the document transition carries data") = properties;
            }
            transition
                .sign_external(
                    &self.key,
                    &self.signer,
                    Some(|_, _| Ok(SecurityLevel::HIGH)),
                )
                .await
                .expect("expected to sign the transition again");
            (document, transition)
        }

        /// Creates the document in a block, which must store it.
        async fn stored(&mut self, type_name: &str, properties: Value, seed: u64) -> Document {
            let (document, create) = self.create_transition(type_name, properties, seed).await;
            paid_fees(self.process(&create));
            document
        }

        /// A replace of `document`, a stored group, setting its `tier`.
        async fn replace_transition(&mut self, document: &Document, tier: u8) -> StateTransition {
            self.replace_transition_of("group", document, tier).await
        }

        /// A replace of `document`, a stored document of `type_name`, setting its `tier`.
        async fn replace_transition_of(
            &mut self,
            type_name: &str,
            document: &Document,
            tier: u8,
        ) -> StateTransition {
            let mut replacement = document.clone();
            replacement.set("tier", Value::U8(tier));
            replacement
                .increment_revision()
                .expect("expected the revision to increment");
            let transition = BatchTransition::new_document_replacement_transition_from_document(
                replacement,
                self.contract
                    .document_type_for_name(type_name)
                    .expect("expected the group type"),
                &self.key,
                self.next_nonce,
                0,
                None,
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("expected the replace transition");
            self.next_nonce += 1;
            transition
        }

        /// A transfer of `document`, a stored group, to the fixture's other identity.
        async fn transfer_transition(&mut self, document: &Document) -> StateTransition {
            let mut transferred = document.clone();
            transferred
                .increment_revision()
                .expect("expected the revision to increment");
            let transition = BatchTransition::new_document_transfer_transition_from_document(
                transferred,
                self.contract
                    .document_type_for_name("group")
                    .expect("expected the group type"),
                self.other.id(),
                &self.key,
                self.next_nonce,
                0,
                None,
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("expected the transfer transition");
            self.next_nonce += 1;
            transition
        }

        /// A price update of `document`, a stored sheet, to `price`.
        async fn price_transition(
            &mut self,
            document: &Document,
            price: Credits,
        ) -> StateTransition {
            let mut listed = document.clone();
            listed
                .increment_revision()
                .expect("expected the revision to increment");
            let transition = BatchTransition::new_document_update_price_transition_from_document(
                listed,
                self.contract
                    .document_type_for_name("sheet")
                    .expect("expected the sheet type"),
                price,
                &self.key,
                self.next_nonce,
                0,
                None,
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("expected the price update transition");
            self.next_nonce += 1;
            transition
        }

        /// A delete of `document`, a stored group.
        async fn delete_transition(&mut self, document: &Document) -> StateTransition {
            self.delete_transition_of("group", document).await
        }

        /// A delete of `document`, a stored document of `type_name`.
        async fn delete_transition_of(
            &mut self,
            type_name: &str,
            document: &Document,
        ) -> StateTransition {
            let transition = BatchTransition::new_document_deletion_transition_from_document(
                document.clone(),
                self.contract
                    .document_type_for_name(type_name)
                    .expect("expected the group type"),
                &self.key,
                self.next_nonce,
                0,
                None,
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("expected the delete transition");
            self.next_nonce += 1;
            transition
        }

        fn process(&self, transition: &StateTransition) -> StateTransitionExecutionResult {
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
                    self.platform_version,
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

        /// What check tx reserves, as bounds, for the state work of `transition` it does not
        /// validate.
        fn reserved_bounds(&self, transition: &StateTransition) -> Vec<ValidationOperation> {
            let state = self.platform.state.load();
            let platform_ref = PlatformRef {
                drive: &self.platform.drive,
                state: &state,
                config: &self.platform.config,
                core_rpc: &self.platform.core_rpc,
            };
            let mut context = StateTransitionExecutionContext::default_for_platform_version(
                self.platform_version,
            )
            .expect("expected an execution context");
            let action = transition
                .transform_into_action_for_signer(
                    &platform_ref,
                    &next_block_info(state.last_block_info()),
                    &None,
                    None,
                    ValidationMode::CheckTx,
                    &mut context,
                    None,
                )
                .expect("expected to transform the batch")
                .into_data()
                .expect("expected an action");
            reserve_unvalidated_state_work(&action, &platform_ref, self.platform_version)
                .expect("expected a reservation")
                .bounds
        }

        /// The error codes of check tx's check of `transition` at `level`, and the fee it
        /// estimates.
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
    }

    fn paid_fees(result: StateTransitionExecutionResult) -> FeeResult {
        match result {
            StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => fee_result,
            other => panic!("expected a successful execution, got {other:?}"),
        }
    }

    /// The price the tests below are written against, and the count the latest version
    /// selects.
    #[test]
    fn should_charge_a_list_element_at_the_price_of_the_latest_version() {
        let platform_version = PlatformVersion::latest();
        assert_eq!(
            platform_version
                .fee_version
                .document_validation
                .rule_list_credits_per_element,
            ELEMENT
        );
        assert_eq!(
            platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .methods
                .property_constraint_list_reads,
            Some(0)
        );
    }

    /// The fees of the first group a fresh fixture creates, in check tx's estimate and in a
    /// block.
    async fn first_group_fees(
        platform_version: &'static PlatformVersion,
        ruled: usize,
        free: usize,
    ) -> (FeeResult, FeeResult) {
        let mut fixture = Fixture::with_balance(platform_version, dash_to_credits!(2));
        let group = fixture.group(ruled, free, 2, 2);
        let (_, create) = fixture.create_transition("group", group, 1).await;
        let (codes, estimate) = fixture.check_tx_at(&create, CheckTxLevel::FirstTimeCheck);
        assert_eq!(codes, Vec::<u32>::new());
        let fees = paid_fees(fixture.process(&create));
        (estimate.expect("expected a fee estimate"), fees)
    }

    /// Two groups holding the same two lists of labels the other way round are stored in the
    /// same bytes, so they pay the same for everything but the lists their rules look
    /// through: the one whose long list is the one `plain` looks in pays more by the
    /// difference in elements, twice, once for each `contains` of the rule, in a block and in
    /// check tx's estimate. The second `contains` is charged although the rule holds without
    /// the judging being cut short.
    #[tokio::test]
    async fn should_charge_a_create_for_the_list_elements_its_rules_look_through() {
        let latest = PlatformVersion::latest();
        let (long_estimate, long_fees) = first_group_fees(latest, 60, 3).await;
        let (short_estimate, short_fees) = first_group_fees(latest, 3, 60).await;
        let difference = 2 * 57 * ELEMENT;

        assert_eq!(long_fees.storage_fee, short_fees.storage_fee);
        assert_eq!(
            long_fees.processing_fee - short_fees.processing_fee,
            difference
        );
        assert_eq!(
            long_estimate.processing_fee - short_estimate.processing_fee,
            difference
        );
    }

    /// Before protocol version 16 nothing is charged for a list: the same two groups pay
    /// the same.
    #[tokio::test]
    async fn should_charge_nothing_for_a_list_at_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let (long_estimate, long_fees) = first_group_fees(version_15, 60, 3).await;
        let (short_estimate, short_fees) = first_group_fees(version_15, 3, 60).await;
        assert_eq!(long_fees, short_fees);
        assert_eq!(long_estimate, short_estimate);
    }

    /// A create a rule refuses is charged like one it accepts: the charge is made before the
    /// rule is judged, and the refusal pays it.
    #[tokio::test]
    async fn should_charge_a_refused_create_for_its_lists_too() {
        let refused = |ruled: usize, free: usize| {
            let mut ruled_labels = plain_labels(ruled - 1)
                .into_array()
                .expect("the labels are an array");
            ruled_labels.push(Value::Text("used".to_string()));
            let mut free_labels = plain_labels(free - 1)
                .into_array()
                .expect("the labels are an array");
            free_labels.push(Value::Text("used".to_string()));
            (Value::Array(ruled_labels), Value::Array(free_labels))
        };
        let mut fees = Vec::new();
        for (ruled, free) in [(60, 3), (3, 60)] {
            // A fresh identity for each, so that both refusals bump a first nonce
            let mut fixture = Fixture::new();
            let (ruled, free) = refused(ruled, free);
            let mut group = fixture.group(0, 0, 2, 2);
            group.set_value("ruled", ruled).expect("the group is a map");
            group.set_value("free", free).expect("the group is a map");
            let (_, create) = fixture.create_transition("group", group, 1).await;
            match fixture.process(&create) {
                StateTransitionExecutionResult::PaidConsensusError {
                    error, actual_fees, ..
                } => {
                    assert_matches!(
                        error,
                        ConsensusError::BasicError(
                            BasicError::DocumentPropertyConstraintViolatedError(_)
                        )
                    );
                    fees.push(actual_fees);
                }
                other => panic!("expected a paid consensus error, got {other:?}"),
            }
        }
        assert_eq!(
            fees[0].processing_fee - fees[1].processing_fee,
            2 * 57 * ELEMENT
        );
    }

    /// A replace is judged against every rule again, and charged for the lists they look
    /// through, as the create was.
    #[tokio::test]
    async fn should_charge_a_replace_for_the_list_elements_its_rules_look_through() {
        let mut fees = Vec::new();
        for (ruled, free) in [(60, 3), (3, 60)] {
            let mut fixture = Fixture::new();
            let group = fixture.group(ruled, free, 2, 2);
            let stored = fixture.stored("group", group, 1).await;
            let replace = fixture.replace_transition(&stored, 2).await;
            fees.push(paid_fees(fixture.process(&replace)));
        }
        assert_eq!(fees[0].storage_fee, fees[1].storage_fee);
        assert_eq!(
            fees[0].processing_fee - fees[1].processing_fee,
            2 * 57 * ELEMENT
        );
    }

    /// A transfer is judged against the rules reading what it changes: `ownerListed`, which
    /// reads the owner, and not `plain`. It is charged for the members that rule looks
    /// through, and for none of the labels.
    #[tokio::test]
    async fn should_charge_a_transfer_for_the_lists_of_the_rules_it_can_break() {
        let transfer_fees = async |ruled: usize, free: usize, members: usize, spare: usize| {
            let mut fixture = Fixture::new();
            let group = fixture.group(ruled, free, members, spare);
            let stored = fixture.stored("group", group, 1).await;
            let transfer = fixture.transfer_transition(&stored).await;
            paid_fees(fixture.process(&transfer))
        };
        let many_members = transfer_fees(3, 3, 60, 2).await;
        let few_members = transfer_fees(3, 3, 2, 60).await;
        assert_eq!(
            many_members.processing_fee - few_members.processing_fee,
            58 * ELEMENT
        );

        // The labels `plain` looks through are not looked through on a transfer
        let many_labels = transfer_fees(60, 3, 2, 2).await;
        let few_labels = transfer_fees(3, 60, 2, 2).await;
        assert_eq!(many_labels.processing_fee, few_labels.processing_fee);
    }

    /// A delete is judged against `deleteConstraints`, and charged for the list its rule
    /// looks through in the stored document.
    #[tokio::test]
    async fn should_charge_a_delete_for_the_lists_its_delete_rules_look_through() {
        let mut fees = Vec::new();
        for (ruled, free) in [(60, 3), (3, 60)] {
            let mut fixture = Fixture::new();
            let group = fixture.group(ruled, free, 2, 2);
            let stored = fixture.stored("group", group, 1).await;
            let delete = fixture.delete_transition(&stored).await;
            fees.push(paid_fees(fixture.process(&delete)));
        }
        assert_eq!(
            fees[0].processing_fee - fees[1].processing_fee,
            57 * ELEMENT
        );
    }

    /// A rule looking in a list of the document a write refers to is charged for that list:
    /// two polls holding the same two lists the other way round are stored in the same
    /// bytes, and a vote on the one with many voters pays more by the difference, once.
    #[tokio::test]
    async fn should_charge_a_create_for_the_list_of_a_referenced_document() {
        let mut fees = Vec::new();
        for (voters, spare) in [(60, 2), (2, 60)] {
            let mut fixture = Fixture::new();
            let owner = fixture.identity.id();
            let poll = fixture
                .stored(
                    "poll",
                    platform_value!({
                        "voters": identifier_list(&[owner], voters),
                        "spare": identifier_list(&[], spare),
                    }),
                    1,
                )
                .await;
            let (_, vote) = fixture
                .create_transition(
                    "vote",
                    platform_value!({
                        "pollId": Value::Identifier(poll.id().to_buffer()),
                        "choice": 1u8,
                    }),
                    2,
                )
                .await;
            fees.push(paid_fees(fixture.process(&vote)));
        }
        assert_eq!(fees[0].storage_fee, fees[1].storage_fee);
        assert_eq!(
            fees[0].processing_fee - fees[1].processing_fee,
            58 * ELEMENT
        );
    }

    /// Check tx counts the charge in what it holds the signer's balance to, on the first
    /// check and on a recheck, which runs no advanced structure validation: a signer holding
    /// what the group with the short ruled list costs, and half the difference more, gets
    /// that one into the mempool and not the other.
    #[tokio::test]
    async fn should_keep_a_signer_who_cannot_pay_for_the_lists_out_of_the_mempool() {
        let latest = PlatformVersion::latest();
        let difference = 2 * 57 * ELEMENT;
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let check = async |ruled: usize, free: usize, balance: Credits| {
                let mut fixture = Fixture::with_balance(latest, balance);
                let group = fixture.group(ruled, free, 2, 2);
                let (_, create) = fixture.create_transition("group", group, 1).await;
                fixture.check_tx_at(&create, level)
            };
            let rich = dash_to_credits!(2);
            let (codes, short_fee) = check(3, 60, rich).await;
            assert_eq!(codes, Vec::<u32>::new());
            let (codes, long_fee) = check(60, 3, rich).await;
            assert_eq!(codes, Vec::<u32>::new());
            let short_fee = short_fee.expect("expected a fee").total_base_fee();
            let long_fee = long_fee.expect("expected a fee").total_base_fee();
            assert_eq!(long_fee - short_fee, difference, "{level:?}");

            let balance = short_fee + difference / 2;
            assert_eq!(
                check(3, 60, balance).await.0,
                Vec::<u32>::new(),
                "{level:?}"
            );
            assert_eq!(
                check(60, 3, balance).await.0,
                vec![INSUFFICIENT_BALANCE],
                "{level:?}"
            );
        }
    }

    /// Check tx does not validate the state of a write, so it cannot know how long the list
    /// of a referenced or stored document is: for each `contains` of the rules a block judges
    /// once that state is read, it holds the payer to the charge for the longest list a typed
    /// array may be. A create of a vote reserves it for the one `contains` of `voterListed`,
    /// a delete of a group for the one of `notPinned`, and a create of a group, whose rules
    /// are all charged from the action, reserves nothing for them. Nothing is reserved at
    /// protocol version 15.
    #[tokio::test]
    async fn should_reserve_the_longest_list_for_the_rules_judged_after_the_state_is_read() {
        let latest = PlatformVersion::latest();
        let longest = u64::from(latest.system_limits.max_typed_array_items);
        let one_list = ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(longest * ELEMENT),
        );
        for (platform_version, reserves) in [
            (latest, true),
            (
                PlatformVersion::get(15).expect("expected protocol version 15"),
                false,
            ),
        ] {
            let mut fixture = Fixture::with_balance(platform_version, dash_to_credits!(2));
            let owner = fixture.identity.id();
            let poll = fixture
                .stored(
                    "poll",
                    platform_value!({
                        "voters": identifier_list(&[owner], 3),
                        "spare": identifier_list(&[], 3),
                    }),
                    1,
                )
                .await;
            let (_, vote) = fixture
                .create_transition(
                    "vote",
                    platform_value!({
                        "pollId": Value::Identifier(poll.id().to_buffer()),
                        "choice": 1u8,
                    }),
                    2,
                )
                .await;
            assert_eq!(
                fixture.reserved_bounds(&vote).contains(&one_list),
                reserves,
                "a vote at protocol version {}",
                platform_version.protocol_version
            );

            let properties = fixture.group(3, 3, 2, 2);
            let (_, create) = fixture
                .create_transition("group", properties.clone(), 3)
                .await;
            assert!(!fixture.reserved_bounds(&create).contains(&one_list));

            let stored = fixture.stored("group", properties, 4).await;
            let delete = fixture.delete_transition(&stored).await;
            assert_eq!(
                fixture.reserved_bounds(&delete).contains(&one_list),
                reserves,
                "a delete at protocol version {}",
                platform_version.protocol_version
            );
        }
    }

    /// The charge is made in place in checks that protocol versions 14 and 15 run too, where
    /// nothing is counted: at protocol version 15 a replace, a transfer, a delete and a vote
    /// on a poll each pay the same whichever of their lists is the long one.
    #[tokio::test]
    async fn should_charge_no_write_for_a_list_at_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let mut fees: Vec<Vec<FeeResult>> = Vec::new();
        for (long, short) in [(60, 3), (3, 60)] {
            let mut paid = Vec::new();
            for write in ["replace", "transfer", "delete"] {
                let mut fixture = Fixture::with_balance(version_15, dash_to_credits!(2));
                let group = fixture.group(long, short, long, short);
                let stored = fixture.stored("group", group, 1).await;
                let transition = match write {
                    "replace" => fixture.replace_transition(&stored, 2).await,
                    "transfer" => fixture.transfer_transition(&stored).await,
                    _ => fixture.delete_transition(&stored).await,
                };
                paid.push(paid_fees(fixture.process(&transition)));
            }
            let mut fixture = Fixture::with_balance(version_15, dash_to_credits!(2));
            let owner = fixture.identity.id();
            let poll = fixture
                .stored(
                    "poll",
                    platform_value!({
                        "voters": identifier_list(&[owner], long),
                        "spare": identifier_list(&[], short),
                    }),
                    1,
                )
                .await;
            let (_, vote) = fixture
                .create_transition(
                    "vote",
                    platform_value!({
                        "pollId": Value::Identifier(poll.id().to_buffer()),
                        "choice": 1u8,
                    }),
                    2,
                )
                .await;
            paid.push(paid_fees(fixture.process(&vote)));
            fees.push(paid);
        }
        assert_eq!(fees[0], fees[1]);
    }

    /// The condition of an `immutable` entry is judged when a replace changes its property,
    /// and charged for the list it looks through in the stored document; a replace that
    /// leaves the property alone judges no condition. Nothing is charged at protocol
    /// version 15.
    #[tokio::test]
    async fn should_charge_a_replace_for_the_list_of_an_immutable_condition() {
        let replace_fees = async |platform_version, ruled: usize, free: usize, tier: u8| {
            let mut fixture = Fixture::with_balance(platform_version, dash_to_credits!(2));
            let card = platform_value!({
                "ruled": plain_labels(ruled),
                "free": plain_labels(free),
                "tier": 1u8,
            });
            let stored = fixture.stored("card", card, 1).await;
            let mut changed = stored.clone();
            changed.set("note", Value::U8(3));
            let replace = fixture.replace_transition_of("card", &changed, tier).await;
            paid_fees(fixture.process(&replace))
        };
        let latest = PlatformVersion::latest();
        let long = replace_fees(latest, 60, 3, 2).await;
        let short = replace_fees(latest, 3, 60, 2).await;
        assert_eq!(long.processing_fee - short.processing_fee, 57 * ELEMENT);

        // `tier` stays 1
        let long = replace_fees(latest, 60, 3, 1).await;
        let short = replace_fees(latest, 3, 60, 1).await;
        assert_eq!(long.processing_fee, short.processing_fee);

        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let long = replace_fees(version_15, 60, 3, 2).await;
        let short = replace_fees(version_15, 3, 60, 2).await;
        assert_eq!(long, short);
    }

    /// The `when` of a permission rule is charged for the list it looks through each time a
    /// decision judges it: once on a create, and by the rule granting a delete, whose `when`
    /// holds two `contains`, twice on a delete.
    #[tokio::test]
    async fn should_charge_a_write_for_the_lists_of_the_permission_conditions_judging_it() {
        let mut created = Vec::new();
        let mut deleted = Vec::new();
        for (ruled, free) in [(60, 3), (3, 60)] {
            let mut fixture = Fixture::new();
            let pass = platform_value!({
                "ruled": plain_labels(ruled),
                "free": plain_labels(free),
            });
            let (document, create) = fixture.create_transition("pass", pass, 1).await;
            created.push(paid_fees(fixture.process(&create)));
            let delete = fixture.delete_transition_of("pass", &document).await;
            deleted.push(paid_fees(fixture.process(&delete)));
        }
        assert_eq!(
            created[0].processing_fee - created[1].processing_fee,
            57 * ELEMENT
        );
        assert_eq!(
            deleted[0].processing_fee - deleted[1].processing_fee,
            2 * 57 * ELEMENT
        );
    }

    /// Check tx reserves for the permission conditions of the rules granting the action
    /// alone: a create of a pass reserves the longest list for its one `contains`, and a
    /// delete for its two. A replace of a card reserves for the condition freezing `tier`
    /// only when it changes `tier`.
    #[tokio::test]
    async fn should_reserve_only_for_the_conditions_that_may_judge_the_write() {
        let latest = PlatformVersion::latest();
        let longest = u64::from(latest.system_limits.max_typed_array_items);
        let lists = |count: u64| {
            ValidationOperation::PrecalculatedOperation(FeeResult::new_from_processing_fee(
                count * longest * ELEMENT,
            ))
        };
        let reserved = |bounds: &[ValidationOperation]| {
            (1..=6)
                .filter(|count| bounds.contains(&lists(*count)))
                .collect::<Vec<u64>>()
        };
        let mut fixture = Fixture::new();
        let pass = platform_value!({ "ruled": plain_labels(3), "free": plain_labels(3) });
        let (document, create) = fixture.create_transition("pass", pass, 1).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&create)), vec![1]);
        paid_fees(fixture.process(&create));
        let delete = fixture.delete_transition_of("pass", &document).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&delete)), vec![2]);

        let card = platform_value!({
            "ruled": plain_labels(3), "free": plain_labels(3), "tier": 1u8,
        });
        let stored = fixture.stored("card", card, 3).await;
        let changes_tier = fixture.replace_transition_of("card", &stored, 2).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&changes_tier)), vec![1]);
        let mut noted = stored.clone();
        noted.set("note", Value::U8(3));
        let keeps_tier = fixture.replace_transition_of("card", &noted, 1).await;
        assert_eq!(
            reserved(&fixture.reserved_bounds(&keeps_tier)),
            Vec::<u64>::new()
        );
    }

    /// The rules reserved for are those the decision selects without reads: a rule granting
    /// the action that does not cover what the write changes is left out. A replace of a listed
    /// document also reserves for the rules granting a price update, which decide on its
    /// listing.
    #[tokio::test]
    async fn should_reserve_only_for_the_permission_rules_that_cover_the_write() {
        let latest = PlatformVersion::latest();
        let longest = u64::from(latest.system_limits.max_typed_array_items);
        let reserved = |bounds: &[ValidationOperation]| {
            (1..=8)
                .filter(|count| {
                    bounds.contains(&ValidationOperation::PrecalculatedOperation(
                        FeeResult::new_from_processing_fee(count * longest * ELEMENT),
                    ))
                })
                .collect::<Vec<u64>>()
        };
        let mut fixture = Fixture::new();
        let sheet = platform_value!({
            "ruled": plain_labels(3), "free": plain_labels(3), "tier": 1u8,
        });
        let (stored, create) = fixture.create_transition("sheet", sheet, 1).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&create)), vec![1]);
        paid_fees(fixture.process(&create));

        let sets_tier = fixture.replace_transition_of("sheet", &stored, 2).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&sets_tier)), vec![1]);
        let mut noted = stored.clone();
        noted.set("note", Value::U8(3));
        let notes = fixture.replace_transition_of("sheet", &noted, 1).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&notes)), vec![2]);

        // Neither replace is sent
        fixture.next_nonce -= 2;
        let lists = fixture.price_transition(&stored, 1_000_000).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&lists)), vec![3]);
        paid_fees(fixture.process(&lists));
        let mut listed = stored.clone();
        listed
            .increment_revision()
            .expect("expected the revision to increment");
        let sets_tier = fixture.replace_transition_of("sheet", &listed, 2).await;
        assert_eq!(reserved(&fixture.reserved_bounds(&sets_tier)), vec![1 + 3]);
    }
}
