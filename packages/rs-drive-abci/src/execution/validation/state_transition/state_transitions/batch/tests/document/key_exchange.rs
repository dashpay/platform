//! The key exchange system contract (protocol version 16): two identities establish one secret
//! in a `keyExchange` document, which the one that starts writes.
//!
//! - `toUserId` and `recipientKeyIndex` name a key of the other identity. Consensus holds it
//!   to existing, not being disabled, having the purpose DECRYPTION and being bound to the
//!   `keyExchange` document type; each failure is a paid refusal.
//! - It does not hold the key to a type: the contract language has no such requirement.
//! - `toUserId` is not the writer.
//! - A pair may exchange more than once.
//! - A document of another contract may refer to an exchange for good, and require it to be
//!   between its own two identities in either direction.

use super::*;

mod key_exchange_tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use dpp::document::Document;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::prelude::{DataContract, IdentityNonce};
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::StateTransition;
    use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
    use dpp::system_data_contracts::SystemDataContract;
    use dpp::tests::json_document::written_for_protocol_version;
    use dpp::util::ml_kem_768_ecdh_p384;
    use serde_json::json;
    use simple_signer::signer::SimpleSigner;
    use std::sync::Arc;

    /// The recipient's ML_KEM_768_ECDH_P384 DECRYPTION key bound to `keyExchange`: the key an
    /// exchange is for.
    const BOUND_KEY: KeyID = 2;
    /// A DECRYPTION key of the recipient with no contract bounds.
    const UNBOUND_KEY: KeyID = 3;
    /// A DECRYPTION key of the recipient bound to `keyExchange` and disabled.
    const DISABLED_KEY: KeyID = 4;
    /// A DECRYPTION key of the recipient bound to `keyExchange` whose type is ML_KEM_768.
    const BOUND_KEY_OF_ANOTHER_TYPE: KeyID = 5;
    /// A DECRYPTION key of the recipient bound to the DashPay `contactRequest` type.
    const KEY_BOUND_TO_DASHPAY: KeyID = 6;
    /// The recipient's critical AUTHENTICATION key.
    const AUTHENTICATION_KEY: KeyID = 1;

    /// A sender, a recipient holding the keys above, and a third identity, on a chain born at
    /// the latest protocol version.
    struct Fixture {
        platform: TempPlatform<MockCoreRPCLike>,
        platform_version: &'static PlatformVersion,
        key_exchange: Arc<DataContract>,
        sender: Identity,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        recipient: Identity,
        recipient_signer: SimpleSigner,
        recipient_key: IdentityPublicKey,
        third: Identity,
        third_signer: SimpleSigner,
        third_key: IdentityPublicKey,
    }

    impl Fixture {
        fn new() -> Self {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (sender, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(1.0));
            let (recipient, recipient_signer, recipient_key) =
                setup_identity(&mut platform, 495, dash_to_credits!(1.0));
            let (third, third_signer, third_key) =
                setup_identity(&mut platform, 311, dash_to_credits!(1.0));

            let key_exchange = platform
                .drive
                .cache
                .system_data_contracts
                .load_key_exchange(platform_version)
                .expect("expected the key exchange system contract");
            let dashpay = platform
                .drive
                .cache
                .system_data_contracts
                .load_dashpay(platform_version)
                .expect("expected the dashpay system contract");

            let bound_to_key_exchange = Some(ContractBounds::SingleContractDocumentType {
                id: key_exchange.id(),
                document_type_name: key_exchange::NAME.to_string(),
            });
            let decryption_key = |id: KeyID,
                                  key_type: KeyType,
                                  data: Vec<u8>,
                                  contract_bounds: Option<ContractBounds>,
                                  disabled_at: Option<u64>| {
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id,
                    purpose: Purpose::DECRYPTION,
                    security_level: SecurityLevel::MEDIUM,
                    contract_bounds,
                    key_type,
                    data: BinaryData::new(data),
                    read_only: false,
                    disabled_at,
                })
            };
            let composite_key = |seed_byte: u8| {
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                    &[seed_byte; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
                )
                .expect("expected an encapsulation key")
            };

            platform
                .drive
                .add_new_non_unique_keys_to_identity(
                    recipient.id().to_buffer(),
                    vec![
                        decryption_key(
                            BOUND_KEY,
                            KeyType::ML_KEM_768_ECDH_P384,
                            composite_key(0x21),
                            bound_to_key_exchange.clone(),
                            None,
                        ),
                        decryption_key(
                            UNBOUND_KEY,
                            KeyType::ML_KEM_768_ECDH_P384,
                            composite_key(0x22),
                            None,
                            None,
                        ),
                        decryption_key(
                            DISABLED_KEY,
                            KeyType::ML_KEM_768_ECDH_P384,
                            composite_key(0x23),
                            bound_to_key_exchange.clone(),
                            Some(1),
                        ),
                        decryption_key(
                            BOUND_KEY_OF_ANOTHER_TYPE,
                            KeyType::ML_KEM_768,
                            composite_key(0x24)
                                [..dpp::util::ml_kem::ML_KEM_768_ENCAPSULATION_KEY_SIZE]
                                .to_vec(),
                            bound_to_key_exchange,
                            None,
                        ),
                        decryption_key(
                            KEY_BOUND_TO_DASHPAY,
                            KeyType::ML_KEM_768_ECDH_P384,
                            composite_key(0x25),
                            Some(ContractBounds::SingleContractDocumentType {
                                id: dashpay.id(),
                                document_type_name: "contactRequest".to_string(),
                            }),
                            None,
                        ),
                    ],
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add the keys to the recipient");

            Fixture {
                platform,
                platform_version,
                key_exchange,
                sender,
                signer,
                key,
                recipient,
                recipient_signer,
                recipient_key,
                third,
                third_signer,
                third_key,
            }
        }

        /// An exchange `owner` starts with `to_user_id`, for that identity's key `key_id`, to
        /// be created under `nonce`.
        fn exchange(
            &self,
            owner: &Identity,
            to_user_id: Identifier,
            key_id: KeyID,
            nonce: IdentityNonce,
        ) -> (Document, Bytes32) {
            let document_type = self
                .key_exchange
                .document_type_for_name(key_exchange::NAME)
                .expect("expected the keyExchange document type");
            let mut rng = StdRng::seed_from_u64(437 + nonce);
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    owner.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    self.platform_version,
                )
                .expect("expected a random document");
            document
                .set_id_for_creation(document_type, &entropy.0, nonce, self.platform_version)
                .expect("expected to set the document id");
            document.set(
                key_exchange::properties::TO_USER_ID,
                Value::Identifier(to_user_id.to_buffer()),
            );
            document.set(
                key_exchange::properties::RECIPIENT_KEY_INDEX,
                Value::U32(key_id),
            );
            (document, entropy)
        }

        /// Creates `document`, of `document_type_name` of `contract`, as `owner`.
        #[allow(clippy::too_many_arguments)]
        async fn create(
            &self,
            contract: &DataContract,
            document_type_name: &str,
            document: Document,
            entropy: Bytes32,
            nonce: IdentityNonce,
            key: &IdentityPublicKey,
            signer: &SimpleSigner,
        ) -> StateTransitionExecutionResult {
            let transition = BatchTransition::new_document_creation_transition_from_document(
                document,
                contract
                    .document_type_for_name(document_type_name)
                    .expect("expected the document type"),
                entropy.0,
                key,
                nonce,
                0,
                None,
                signer,
                self.platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");
            self.process(transition)
        }

        /// Creates an exchange the sender starts with the recipient for the key `key_id`.
        async fn send(
            &self,
            key_id: KeyID,
            nonce: IdentityNonce,
        ) -> StateTransitionExecutionResult {
            let (document, entropy) =
                self.exchange(&self.sender, self.recipient.id(), key_id, nonce);
            self.create(
                &self.key_exchange,
                key_exchange::NAME,
                document,
                entropy,
                nonce,
                &self.key,
                &self.signer,
            )
            .await
        }

        fn process(&self, transition: StateTransition) -> StateTransitionExecutionResult {
            let platform_state = self.platform.state.load();
            let transaction = self.platform.drive.grove.start_transaction();
            let processing_result = self
                .platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected a serialized state transition")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    self.platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");
            self.platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");
            processing_result.into_execution_results().remove(0)
        }
    }

    fn paid_error(result: StateTransitionExecutionResult) -> ConsensusError {
        let StateTransitionExecutionResult::PaidConsensusError { error, .. } = result else {
            panic!("expected a paid consensus error, got {result:?}");
        };
        error
    }

    /// An exchange to a DECRYPTION key the recipient bound to `keyExchange` is stored, and so
    /// is a second one between the same two identities: no index is unique.
    #[tokio::test]
    async fn should_create_an_exchange_and_a_second_one_for_the_same_pair() {
        let fixture = Fixture::new();
        assert!(fixture.platform_version.protocol_version >= 16);

        for nonce in [2, 3] {
            assert_matches!(
                fixture.send(BOUND_KEY, nonce).await,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "exchange under nonce {nonce}"
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_an_exchange_with_oneself() {
        let fixture = Fixture::new();
        // The recipient holds the bound key, so only the writer being the recipient is wrong
        let (document, entropy) =
            fixture.exchange(&fixture.recipient, fixture.recipient.id(), BOUND_KEY, 2);
        let result = fixture
            .create(
                &fixture.key_exchange,
                key_exchange::NAME,
                document,
                entropy,
                2,
                &fixture.recipient_key,
                &fixture.recipient_signer,
            )
            .await;

        assert_matches!(
            paid_error(result),
            ConsensusError::BasicError(BasicError::DocumentPropertyNotDistinctError(_))
        );
    }

    /// The key must be bound to the `keyExchange` type: a key with no bounds and a key bound
    /// to a type of another contract are both refused.
    #[tokio::test]
    async fn should_refuse_an_exchange_for_a_key_not_bound_to_the_type() {
        for (key_id, actual) in [
            (UNBOUND_KEY, "no contract bounds"),
            (KEY_BOUND_TO_DASHPAY, " document type contactRequest"),
        ] {
            let fixture = Fixture::new();
            assert_matches!(
                paid_error(fixture.send(key_id, 2).await),
                ConsensusError::StateError(
                    StateError::ReferencedIdentityKeyRequirementNotMetError(ref e)
                ) if e.document_type_name() == key_exchange::NAME
                    && e.path() == key_exchange::properties::TO_USER_ID
                    && e.key_id() == key_id
                    && e.field() == "boundTo"
                    && e.required() == key_exchange::NAME
                    && e.actual().ends_with(actual),
                "key {key_id}"
            );
        }
    }

    #[tokio::test]
    async fn should_refuse_an_exchange_for_a_key_of_another_purpose() {
        let fixture = Fixture::new();
        assert_matches!(
            paid_error(fixture.send(AUTHENTICATION_KEY, 2).await),
            ConsensusError::StateError(
                StateError::ReferencedIdentityKeyRequirementNotMetError(ref e)
            ) if e.field() == "purpose"
                && e.required() == "decryption"
                && e.actual() == "authentication"
        );
    }

    #[tokio::test]
    async fn should_refuse_an_exchange_for_a_disabled_key() {
        let fixture = Fixture::new();
        assert_matches!(
            paid_error(fixture.send(DISABLED_KEY, 2).await),
            ConsensusError::StateError(StateError::ReferencedIdentityKeyDisabledError(_))
        );
    }

    /// A key the recipient does not hold, and a recipient that does not exist, are both a key
    /// that is not found.
    #[tokio::test]
    async fn should_refuse_an_exchange_for_a_key_that_does_not_exist() {
        let fixture = Fixture::new();
        assert_matches!(
            paid_error(fixture.send(99, 2).await),
            ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(_))
        );

        let fixture = Fixture::new();
        let (document, entropy) =
            fixture.exchange(&fixture.sender, Identifier::from([9; 32]), BOUND_KEY, 2);
        let result = fixture
            .create(
                &fixture.key_exchange,
                key_exchange::NAME,
                document,
                entropy,
                2,
                &fixture.key,
                &fixture.signer,
            )
            .await;
        assert_matches!(
            paid_error(result),
            ConsensusError::StateError(StateError::ReferencedIdentityKeyNotFoundError(_))
        );
    }

    /// Consensus requires a key's purpose and what it is bound to, not its type: an ML_KEM_768
    /// key bound to `keyExchange` is accepted, though no ML_KEM_768_ECDH_P384 ciphertext can
    /// be opened with it. Choosing a key of the right type is the sender's part.
    #[tokio::test]
    async fn should_not_hold_the_recipient_key_to_a_key_type() {
        let fixture = Fixture::new();
        assert_matches!(
            fixture.send(BOUND_KEY_OF_ANOTHER_TYPE, 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The schema holds the two byte arrays to their sizes.
    #[tokio::test]
    async fn should_refuse_a_ciphertext_or_a_recovery_of_another_size() {
        for (property, length) in [
            (
                key_exchange::properties::KEM_CIPHERTEXT,
                key_exchange::KEM_CIPHERTEXT_LENGTH - 1,
            ),
            (
                key_exchange::properties::SENDER_RECOVERY,
                key_exchange::SENDER_RECOVERY_LENGTH + 1,
            ),
        ] {
            let fixture = Fixture::new();
            let (mut document, entropy) =
                fixture.exchange(&fixture.sender, fixture.recipient.id(), BOUND_KEY, 2);
            document.set(property, Value::Bytes(vec![7; length]));
            let result = fixture
                .create(
                    &fixture.key_exchange,
                    key_exchange::NAME,
                    document,
                    entropy,
                    2,
                    &fixture.key,
                    &fixture.signer,
                )
                .await;

            assert_matches!(
                paid_error(result),
                ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                "{property} of {length} bytes"
            );
        }
    }

    /// A contract of an application whose `message` names the exchange it is encrypted
    /// under: a `keyExchange` document that never goes away, between the message's writer and
    /// its `toUserId`, started by either of them.
    fn application_contract() -> serde_json::Value {
        let key_exchange_id = SystemDataContract::KeyExchange
            .id()
            .to_string(dpp::platform_value::string_encoding::Encoding::Base58);
        let exchange_started_by = |owner: &str, to_user: &str| {
            json!({
                "type": "permanentDocument",
                "contractId": key_exchange_id,
                "documentType": key_exchange::NAME,
                "where": {
                    "$ownerId": owner,
                    "toUserId": to_user
                }
            })
        };
        json!({
            "$formatVersion": "1",
            "id": "4Bqs6itzfoDXzmgQibYZQABbqYsXmawVf7SKe3mKDQVd",
            "ownerId": "2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU",
            "version": 1,
            "documentSchemas": {
                "message": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "toUserId": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "position": 0
                        },
                        "keyExchangeId": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "anyOf": [
                                    exchange_started_by("$ownerId", "toUserId"),
                                    exchange_started_by("toUserId", "$ownerId")
                                ]
                            },
                            "position": 1
                        }
                    },
                    "required": ["toUserId", "keyExchangeId"],
                    "additionalProperties": false
                }
            }
        })
    }

    /// Registers the application contract as the third identity, through a contract create
    /// transition, so the reference into the key exchange contract is checked against the
    /// contract in state.
    async fn register_application_contract(fixture: &Fixture) -> DataContract {
        let platform_version = fixture.platform_version;
        let contract = DataContract::from_json(application_contract(), false, platform_version)
            .expect("expected the application contract");
        let contract = written_for_protocol_version(contract, platform_version)
            .expect("expected the contract to name its integer types");
        let transition = DataContractCreateTransition::new_from_data_contract(
            contract,
            2,
            &fixture.third.clone().into_partial_identity_info(),
            fixture.third_key.id(),
            &fixture.third_signer,
            platform_version,
            None,
        )
        .await
        .expect("expected a contract create transition");
        let id = DataContract::generate_data_contract_id_v0(fixture.third.id(), 2);

        assert_matches!(
            fixture.process(transition),
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a permanentDocument reference into the key exchange contract registers"
        );

        fixture
            .platform
            .drive
            .fetch_contract(id.to_buffer(), None, None, None, platform_version)
            .value
            .expect("expected to fetch the application contract")
            .expect("expected the application contract to be stored")
            .contract
            .clone()
    }

    /// A message of `owner` to `to_user_id` under the exchange `key_exchange_id`.
    fn message(
        fixture: &Fixture,
        application: &DataContract,
        owner: &Identity,
        to_user_id: Identifier,
        key_exchange_id: Identifier,
        nonce: IdentityNonce,
    ) -> (Document, Bytes32) {
        let document_type = application
            .document_type_for_name("message")
            .expect("expected the message document type");
        let mut rng = StdRng::seed_from_u64(811 + nonce);
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = document_type
            .random_document_with_identifier_and_entropy(
                &mut rng,
                owner.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                fixture.platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(document_type, &entropy.0, nonce, fixture.platform_version)
            .expect("expected to set the document id");
        document.set("toUserId", Value::Identifier(to_user_id.to_buffer()));
        document.set(
            "keyExchangeId",
            Value::Identifier(key_exchange_id.to_buffer()),
        );
        (document, entropy)
    }

    /// What the DashPay contact request does with an exchange: a document of another contract
    /// refers to a `keyExchange` document as a `permanentDocument`, and requires it to be
    /// between its writer and its recipient, whichever of the two started it.
    #[tokio::test]
    async fn should_let_another_contract_refer_to_an_exchange_of_its_two_identities() {
        let fixture = Fixture::new();
        let application = register_application_contract(&fixture).await;

        let (exchange, entropy) =
            fixture.exchange(&fixture.sender, fixture.recipient.id(), BOUND_KEY, 2);
        let exchange_id = exchange.id();
        assert_matches!(
            fixture
                .create(
                    &fixture.key_exchange,
                    key_exchange::NAME,
                    exchange,
                    entropy,
                    2,
                    &fixture.key,
                    &fixture.signer,
                )
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        // The identity that started the exchange writes to the other one
        let (document, entropy) = message(
            &fixture,
            &application,
            &fixture.sender,
            fixture.recipient.id(),
            exchange_id,
            2,
        );
        assert_matches!(
            fixture
                .create(
                    &application,
                    "message",
                    document,
                    entropy,
                    2,
                    &fixture.key,
                    &fixture.signer,
                )
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "from the identity that started the exchange"
        );

        // The other one answers under the same exchange
        let (document, entropy) = message(
            &fixture,
            &application,
            &fixture.recipient,
            fixture.sender.id(),
            exchange_id,
            2,
        );
        assert_matches!(
            fixture
                .create(
                    &application,
                    "message",
                    document,
                    entropy,
                    2,
                    &fixture.recipient_key,
                    &fixture.recipient_signer,
                )
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "from the identity the exchange was addressed to"
        );

        // A third identity cannot use the exchange of the other two, to either of them
        for (to_user_id, nonce) in [(fixture.recipient.id(), 3), (fixture.sender.id(), 4)] {
            let (document, entropy) = message(
                &fixture,
                &application,
                &fixture.third,
                to_user_id,
                exchange_id,
                nonce,
            );
            assert_matches!(
                paid_error(
                    fixture
                        .create(
                            &application,
                            "message",
                            document,
                            entropy,
                            nonce,
                            &fixture.third_key,
                            &fixture.third_signer,
                        )
                        .await
                ),
                ConsensusError::StateError(StateError::ReferencedDocumentPropertyMismatchError(_)),
                "from a third identity"
            );
        }

        // An id that names no exchange
        let (document, entropy) = message(
            &fixture,
            &application,
            &fixture.sender,
            fixture.recipient.id(),
            Identifier::from([5; 32]),
            3,
        );
        assert_matches!(
            paid_error(
                fixture
                    .create(
                        &application,
                        "message",
                        document,
                        entropy,
                        3,
                        &fixture.key,
                        &fixture.signer,
                    )
                    .await
            ),
            ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_))
        );
    }
}
