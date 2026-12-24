//! References to the documents of the keyword search contract, the search entries of other
//! contracts. A contract update deletes the entries of what its contract no longer lists.
//! Through protocol version 15 the search contract says its documents never leave state, so a
//! `permanentDocument` reference to an entry is accepted and can end up pointing at nothing.
//! From protocol version 16 it says they may (`canBeDeleted: "onlyWhenConsumed"`, v16 note 51),
//! and only a `deletableDocument` reference may name one.

use super::*;

mod search_entry_reference_tests {
    use super::super::reference_test_setup::process_and_commit;
    use super::*;
    use crate::platform_types::platform_state::PlatformState;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::accessors::v1::DataContractV1Setters;
    use dpp::data_contract::{DataContract, DataContractFactory};
    use dpp::data_contracts::SystemDataContract;
    use dpp::document::Document;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::platform_value::platform_value;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
    use dpp::state_transition::StateTransition;
    use simple_signer::signer::SimpleSigner;
    use std::sync::Arc;

    const ENTRY_TYPES: [&str; 3] = ["contractKeywords", "shortDescription", "fullDescription"];

    /// A chain with a contract listing the keyword `word` and a description, and an identity
    /// that registers contracts referring to its entries.
    struct Chain {
        platform: TempPlatform<MockCoreRPCLike>,
        identity: Identity,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        platform_version: &'static PlatformVersion,
        listed: DataContract,
        nonce: u64,
    }

    impl Chain {
        fn born_at(protocol_version: u32) -> Self {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("a known protocol version");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .with_no_core_masternodes()
                .set_genesis_state();
            let (identity, signer, key) =
                setup_identity(&mut platform, 958, dash_to_credits!(20.0));
            let mut listed = contract_of(
                platform_value!({
                    "note": {
                        "type": "object",
                        "properties": {
                            "text": { "type": "string", "position": 0, "maxLength": 20 }
                        },
                        "additionalProperties": false
                    }
                }),
                Identifier::new([7; 32]),
                platform_version,
            );
            listed.set_keywords(vec!["word".to_string()]);
            listed.set_description(Some("what it is for".to_string()));
            let chain = Chain {
                platform,
                identity,
                signer,
                key,
                platform_version,
                listed,
                nonce: 0,
            };
            chain.apply_listed();
            chain
        }

        fn apply_listed(&self) {
            self.platform
                .drive
                .apply_contract(
                    &self.listed,
                    BlockInfo::default(),
                    true,
                    StorageFlags::optional_default_as_cow(),
                    None,
                    self.platform_version,
                )
                .expect("the listed contract is applied");
        }

        /// Updates the listed contract to list nothing.
        fn clear_listing(&mut self) {
            self.listed.set_keywords(vec![]);
            self.listed.set_description(None);
            self.listed.increment_version();
            self.apply_listed();
        }

        /// Runs the first block of protocol version 16.
        fn upgrade_to_16(&mut self) {
            let platform_version = PlatformVersion::get(16).expect("protocol version 16");
            let transaction = self.platform.drive.grove.start_transaction();
            self.platform
                .perform_events_on_first_block_of_protocol_change(
                    &self.platform.state.load(),
                    &mut PlatformState::clone(&self.platform.state.load()),
                    &BlockInfo::default(),
                    &transaction,
                    self.platform_version.protocol_version,
                    platform_version,
                )
                .expect("the upgrade succeeds");
            self.platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("the upgrade is committed");
            self.platform
                .drive
                .cache
                .data_contracts
                .merge_and_clear_block_cache();
            let mut state = PlatformState::clone(&self.platform.state.load());
            state.set_current_protocol_version_in_consensus(16);
            self.platform.state.store(Arc::new(state));
            self.platform_version = platform_version;
        }

        /// The result of `transition`: `Ok`, or the consensus error it was refused with, paid.
        fn process(&self, transition: &StateTransition) -> Result<(), ConsensusError> {
            let result = process_and_commit(
                &self.platform,
                &self.platform.state.load(),
                transition,
                self.platform_version,
            );
            match result.into_execution_results().remove(0) {
                StateTransitionExecutionResult::SuccessfulExecution { .. } => Ok(()),
                PaidConsensusError { error, .. } => Err(error),
                other => panic!("expected an execution or a paid refusal, got {other:?}"),
            }
        }

        /// Registers a contract with the document type `card`, and returns it as stored.
        async fn register(&mut self, card: Value) -> Result<DataContract, ConsensusError> {
            self.nonce += 1;
            let id = DataContract::generate_data_contract_id_v0(self.identity.id(), self.nonce);
            let transition = DataContractCreateTransition::new_from_data_contract(
                contract_of(
                    platform_value!({ "card": card }),
                    self.identity.id(),
                    self.platform_version,
                ),
                self.nonce,
                &self.identity.clone().into_partial_identity_info(),
                self.key.id(),
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("build the registration");
            self.process(&transition)?;
            Ok(self.stored(id))
        }

        fn stored(&self, id: Identifier) -> DataContract {
            self.platform
                .drive
                .fetch_contract(id.to_buffer(), None, None, None, self.platform_version)
                .value
                .expect("the contract is read")
                .expect("the contract is in state")
                .contract
                .clone()
        }

        /// The listed contract's entry of `entry_type`.
        fn entry(&self, entry_type: &str) -> Option<Document> {
            self.only_document(
                &self.stored(SystemDataContract::KeywordSearch.id()),
                entry_type,
            )
        }

        /// The one document of `document_type_name` in state, if there is one.
        fn only_document(
            &self,
            contract: &DataContract,
            document_type_name: &str,
        ) -> Option<Document> {
            let document_type = contract
                .document_type_for_name(document_type_name)
                .expect("the document type");
            self.platform
                .drive
                .query_documents(
                    DriveDocumentQuery::all_items_query(contract, document_type, None),
                    None,
                    false,
                    None,
                    Some(self.platform_version.protocol_version),
                )
                .expect("the documents are read")
                .documents_owned()
                .pop()
        }

        /// Creates a `card` of `contract` with `properties`, by the nonce `nonce`: 2 is the
        /// first one, after the registration of the contract.
        async fn create_card(
            &self,
            contract: &DataContract,
            properties: &[(&str, Value)],
            nonce: u64,
        ) -> Result<(), ConsensusError> {
            let document_type = contract.document_type_for_name("card").expect("the type");
            let mut rng = StdRng::seed_from_u64(nonce);
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut card = document_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    self.identity.id(),
                    entropy,
                    DocumentFieldFillType::DoNotFillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    self.platform_version,
                )
                .expect("a card");
            for (property, value) in properties {
                card.set(property, value.clone());
            }
            let transition = BatchTransition::new_document_creation_transition_from_document(
                card,
                document_type,
                entropy.0,
                &self.key,
                nonce,
                0,
                None,
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("build the create");
            self.process(&transition)
        }
    }

    fn contract_of(
        schemas: Value,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> DataContract {
        DataContractFactory::new(platform_version.protocol_version)
            .expect("the contract factory")
            .create_with_value_config(owner_id, 1, schemas, None, None)
            .expect("the contract is built")
            .data_contract_owned()
    }

    fn search_contract_id() -> String {
        SystemDataContract::KeywordSearch
            .id()
            .to_string(Encoding::Base58)
    }

    /// A document type whose `entryId` refers to an entry of `entry_type` as `kind`.
    fn card(kind: &str, entry_type: &str) -> Value {
        platform_value!({
            "type": "object",
            "properties": {
                "entryId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0,
                    "refersTo": {
                        "type": kind,
                        "contractId": search_contract_id(),
                        "documentType": entry_type
                    }
                },
                "remark": { "type": "string", "position": 1, "maxLength": 20 }
            },
            "required": ["entryId"],
            "additionalProperties": false
        })
    }

    /// A document type whose `entryId` refers to a document of the type the card names.
    fn card_naming_its_target() -> Value {
        platform_value!({
            "type": "object",
            "properties": {
                "entryId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0,
                    "refersTo": {
                        "type": "permanentDocument",
                        "contractId": "$self.entryContractId",
                        "documentType": "$self.entryType"
                    }
                },
                "entryContractId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 1
                },
                "entryType": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 64,
                    "position": 2
                }
            },
            "required": ["entryId", "entryContractId", "entryType"],
            "additionalProperties": false
        })
    }

    /// A document type whose `memberId` must be in a list an entry holds.
    fn card_of_a_list(entry_type: &str) -> Value {
        platform_value!({
            "type": "object",
            "properties": {
                "listId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0
                },
                "memberId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 1,
                    "refersTo": {
                        "type": "permanentDocument",
                        "contractId": search_contract_id(),
                        "documentType": entry_type,
                        "findBy": { "$id": "listId" },
                        "inList": "contractId"
                    }
                }
            },
            "required": ["listId", "memberId"],
            "additionalProperties": false
        })
    }

    fn refused_as_deletable<T>(result: &Result<T, ConsensusError>) -> bool {
        matches!(
            result,
            Err(ConsensusError::StateError(
                StateError::ReferencedDocumentTypeDeletableError(_)
            ))
        )
    }

    fn identifier(id: Identifier) -> Value {
        Value::Identifier(id.to_buffer())
    }

    #[tokio::test]
    async fn should_register_a_reference_to_an_entry_as_the_kind_of_its_version() {
        for protocol_version in [14, 15, 16] {
            let mut chain = Chain::born_at(protocol_version);
            for entry_type in ENTRY_TYPES {
                let context = format!("{entry_type} at protocol version {protocol_version}");

                let permanent = chain.register(card("permanentDocument", entry_type)).await;
                let deletable = chain.register(card("deletableDocument", entry_type)).await;
                let list = chain.register(card_of_a_list(entry_type)).await;

                if protocol_version < 16 {
                    assert!(permanent.is_ok(), "{context}: {permanent:?}");
                    assert_matches!(
                        deletable,
                        Err(ConsensusError::StateError(
                            StateError::ReferencedDocumentTypeNotDeletableError(_)
                        )),
                        "{context}"
                    );
                    // An entry holds no list, which is what refuses this one
                    assert!(list.is_err() && !refused_as_deletable(&list), "{context}");
                } else {
                    assert!(refused_as_deletable(&permanent), "{context}: {permanent:?}");
                    assert!(deletable.is_ok(), "{context}: {deletable:?}");
                    assert!(refused_as_deletable(&list), "{context}: {list:?}");
                }
            }
        }
    }

    #[tokio::test]
    async fn should_judge_an_entry_a_document_names_as_the_kind_of_its_version() {
        for protocol_version in [15, 16] {
            let mut chain = Chain::born_at(protocol_version);
            let contract = chain
                .register(card_naming_its_target())
                .await
                .expect("a type naming its target through the document is accepted");
            for (nonce, entry_type) in (2..).zip(ENTRY_TYPES) {
                let entry = chain.entry(entry_type).expect("the entry").id();

                let created = chain
                    .create_card(
                        &contract,
                        &[
                            ("entryId", identifier(entry)),
                            (
                                "entryContractId",
                                identifier(SystemDataContract::KeywordSearch.id()),
                            ),
                            ("entryType", Value::Text(entry_type.to_string())),
                        ],
                        nonce,
                    )
                    .await;

                let context = format!("{entry_type} at {protocol_version}: {created:?}");
                if protocol_version < 16 {
                    assert!(created.is_ok(), "{context}");
                } else {
                    assert!(refused_as_deletable(&created), "{context}");
                }
            }
        }
    }

    /// A `deletableDocument` reference promises only that the entry existed when the card was
    /// written: a card cannot point at a removed entry, nor be replaced while it does.
    #[tokio::test]
    async fn should_hold_a_reference_to_a_removed_entry_to_the_rules_of_a_deletable_one() {
        for entry_type in ENTRY_TYPES {
            let mut chain = Chain::born_at(16);
            let contract = chain
                .register(card("deletableDocument", entry_type))
                .await
                .expect("the reference is accepted");
            let entry = [(
                "entryId",
                identifier(chain.entry(entry_type).expect("the entry").id()),
            )];
            chain
                .create_card(&contract, &entry, 2)
                .await
                .expect("a card for an entry in state");

            chain.clear_listing();
            assert!(chain.entry(entry_type).is_none());

            let another = chain.create_card(&contract, &entry, 3).await;
            let mut stored = chain.only_document(&contract, "card").expect("the card");
            stored.bump_revision();
            stored.set("remark", Value::Text("edited".to_string()));
            let edited = chain.process(&replace(&chain, &contract, stored, 4).await);
            for refused in [another, edited] {
                assert_matches!(
                    refused,
                    Err(ConsensusError::StateError(
                        StateError::ReferencedEntityNotFoundError(_)
                    )),
                    "{entry_type}"
                );
            }
        }
    }

    async fn replace(
        chain: &Chain,
        contract: &DataContract,
        card: Document,
        nonce: u64,
    ) -> StateTransition {
        BatchTransition::new_document_replacement_transition_from_document(
            card,
            contract.document_type_for_name("card").expect("the type"),
            &chain.key,
            nonce,
            0,
            None,
            &chain.signer,
            chain.platform_version,
            None,
        )
        .await
        .expect("build the replace")
    }

    /// A contract that declared a permanent reference to an entry before protocol version 16
    /// keeps its documents, and can edit them where they leave the reference alone. It gets no
    /// new reference to an entry, and no update: each check judges the declaration again.
    #[tokio::test]
    async fn should_refuse_new_uses_of_a_permanent_reference_declared_before_version_16() {
        for entry_type in ENTRY_TYPES {
            let mut chain = Chain::born_at(15);
            let contract = chain
                .register(card("permanentDocument", entry_type))
                .await
                .expect("accepted at protocol version 15");
            let entry = [(
                "entryId",
                identifier(chain.entry(entry_type).expect("the entry").id()),
            )];
            chain
                .create_card(&contract, &entry, 2)
                .await
                .expect("a card at protocol version 15");

            chain.upgrade_to_16();
            let mut contract = chain.stored(contract.id());

            let mut stored = chain.only_document(&contract, "card").expect("the card");
            stored.bump_revision();
            stored.set("remark", Value::Text("edited".to_string()));
            let edited = chain.process(&replace(&chain, &contract, stored, 3).await);
            assert!(edited.is_ok(), "{entry_type}: {edited:?}");

            let created = chain.create_card(&contract, &entry, 4).await;
            assert!(refused_as_deletable(&created), "{entry_type}: {created:?}");

            contract.increment_version();
            let update = DataContractUpdateTransition::new_from_data_contract(
                contract,
                &chain.identity.clone().into_partial_identity_info(),
                chain.key.id(),
                5,
                0,
                &chain.signer,
                chain.platform_version,
                None,
            )
            .await
            .expect("build the update");
            let updated = chain.process(&update);
            assert!(refused_as_deletable(&updated), "{entry_type}: {updated:?}");
        }
    }
}
