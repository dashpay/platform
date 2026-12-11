//! The DashPay system contract's checks as the contract states them from
//! protocol version 15 (DashPay v3), against the data triggers that made them up
//! to protocol version 14 (DashPay v2, data trigger bindings 2).
//!
//! - A contact request to oneself: `distinctFrom: "$ownerId"` on `toUserId`
//!   (10419), where the trigger refused it (40500).
//! - A contact request to an identity that does not exist: `refersTo` identity on
//!   `toUserId` (40120), where the trigger refused it (40500).
//! - An account label that is not an IV plus whole AES blocks: `encryptedFor`
//!   (10420), accepted up to protocol version 14.
//! - A contact request's shielded address, the optional `encryptedShieldedAddress`
//!   DashPay v3 adds: an IV plus whole AES blocks (10420), and no property of
//!   DashPay v2.
//! - A profile payment address whose type byte is not 0x00 or 0x01, on create and
//!   on replace: the `byteAt` rules (10422), where the trigger refused it (40500).
//! - A profile without either payment address or both, on create and on replace:
//!   accepted by the trigger and by the rules alike.
//!
//! All of them are judged at protocol version 15, the last whose DashPay is v3. From
//! 16, DashPay v4 takes no new `contactRequest` and holds its hybrid contact
//! request, `contactRequestV2`, to the same checks but the IV plus whole blocks,
//! and it gives a profile a post-quantum Platform address and takes no new one of
//! the two earlier types (`dashpay_v4`).

use super::*;

pub(super) mod dashpay_v3_tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TempPlatform;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::state::data_trigger::DataTriggerError;
    use dpp::data_contract::document_type::{DocumentPropertyReferenceTarget, DocumentTypeRef};
    use dpp::document::{Document, DocumentV0Getters};
    use dpp::identity::{Identity, IdentityPublicKey};
    use dpp::prelude::{DataContract, IdentityNonce};
    use dpp::state_transition::StateTransition;
    use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
    use dpp::util::ml_kem_768_ecdh_p384;
    use simple_signer::signer::SimpleSigner;
    use std::sync::Arc;

    /// The last protocol version whose DashPay checks are data triggers.
    const PROTOCOL_VERSION_WITH_TRIGGERS: u32 = 14;

    /// The last protocol version whose DashPay is v3.
    const PROTOCOL_VERSION_WITH_DASHPAY_V3: u32 = 15;

    pub(in super::super) struct Fixture {
        platform: TempPlatform<MockCoreRPCLike>,
        pub(in super::super) platform_version: &'static PlatformVersion,
        dashpay: Arc<DataContract>,
        sender: Identity,
        signer: SimpleSigner,
        key: IdentityPublicKey,
        recipient: Identity,
    }

    impl Fixture {
        pub(in super::super) fn new(protocol_version: u32) -> Self {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected a known protocol version");
            let mut platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let (sender, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));
            let (recipient, ..) = setup_identity(&mut platform, 495, dash_to_credits!(0.1));

            let dashpay = platform
                .drive
                .cache
                .system_data_contracts
                .load_dashpay(platform_version)
                .expect("expected the dashpay system contract");

            Fixture {
                platform,
                platform_version,
                dashpay,
                sender,
                signer,
                key,
                recipient,
            }
        }

        pub(in super::super) fn latest() -> Self {
            Self::new(PlatformVersion::latest().protocol_version)
        }

        fn with_triggers() -> Self {
            Self::new(PROTOCOL_VERSION_WITH_TRIGGERS)
        }

        pub(in super::super) fn with_dashpay_v3() -> Self {
            Self::new(PROTOCOL_VERSION_WITH_DASHPAY_V3)
        }

        /// A random document of the sender, its id derived for a create under `nonce`.
        fn random_document(
            &self,
            document_type_name: &str,
            seed: u64,
            nonce: IdentityNonce,
        ) -> (Document, Bytes32) {
            let document_type = self
                .dashpay
                .document_type_for_name(document_type_name)
                .expect("expected the document type");
            let mut rng = StdRng::seed_from_u64(seed);
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    self.sender.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    self.platform_version,
                )
                .expect("expected a random document");
            document
                .set_id_for_creation(document_type, &entropy.0, nonce, self.platform_version)
                .expect("expected to set the document id");
            (document, entropy)
        }

        /// The identity the sender writes its contact requests to.
        pub(in super::super) fn recipient_id(&self) -> Identifier {
            self.recipient.id()
        }

        /// The identity that writes the contact requests.
        pub(in super::super) fn sender_id(&self) -> Identifier {
            self.sender.id()
        }

        /// A contact request from the sender to `to_user_id` whose account label
        /// is `label_length` bytes.
        pub(in super::super) fn contact_request(
            &self,
            to_user_id: Identifier,
            label_length: usize,
        ) -> (Document, Bytes32) {
            self.contact_request_of("contactRequest", to_user_id, label_length, 2)
        }

        /// A request of the document type `document_type_name`, `contactRequest` or
        /// `contactRequestV2`, from the sender to `to_user_id`, to be created under `nonce`.
        /// Its account label is `label_length` bytes. The random fill gives every property
        /// the type declares: a `contactRequestV2` gets a random `keyExchangeId`, which a
        /// test replaces with the id of an exchange in state, and has no key indexes.
        pub(in super::super) fn contact_request_of(
            &self,
            document_type_name: &str,
            to_user_id: Identifier,
            label_length: usize,
            nonce: IdentityNonce,
        ) -> (Document, Bytes32) {
            let (mut document, entropy) = self.random_document(document_type_name, 437, nonce);
            document.set("toUserId", Value::Identifier(to_user_id.to_buffer()));
            if document.get("senderKeyIndex").is_some() {
                document.set("senderKeyIndex", Value::U32(1));
                document.set("recipientKeyIndex", Value::U32(1));
            }
            document.set("accountReference", Value::U32(0));
            document.set("encryptedPublicKey", Value::Bytes(vec![7u8; 96]));
            document.set(
                "encryptedAccountLabel",
                Value::Bytes(vec![8u8; label_length]),
            );
            // DashPay v3's optional shielded address, which the random fill gives any
            // length from 64 to 80: left out unless a test sets it.
            document.remove("encryptedShieldedAddress");
            (document, entropy)
        }

        /// Stores a `keyExchange` document `owner` wrote to `to_user_id` in state
        /// ([`store_key_exchange`]) and returns its id.
        pub(in super::super) fn store_key_exchange(
            &self,
            owner: Identifier,
            to_user_id: Identifier,
            seed: u8,
        ) -> Identifier {
            store_key_exchange(
                &self.platform,
                owner,
                to_user_id,
                seed,
                self.platform_version,
            )
        }

        /// Gives the recipient the key a key exchange is written to under `key_id`: an
        /// `ML_KEM_768_ECDH_P384` DECRYPTION key bound to the key exchange contract's
        /// `keyExchange` type.
        pub(in super::super) fn add_recipient_key_exchange_key(&self, key_id: KeyID) {
            let key_exchange_contract = self
                .platform
                .drive
                .cache
                .system_data_contracts
                .load_key_exchange(self.platform_version)
                .expect("expected the key exchange system contract");
            let encapsulation_key = ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                &[0x21; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
            )
            .expect("expected an encapsulation key");
            let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: key_id,
                purpose: Purpose::DECRYPTION,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: Some(ContractBounds::SingleContractDocumentType {
                    id: key_exchange_contract.id(),
                    document_type_name: key_exchange::NAME.to_string(),
                }),
                key_type: KeyType::ML_KEM_768_ECDH_P384,
                data: BinaryData::new(encapsulation_key),
                read_only: false,
                disabled_at: None,
            });
            self.platform
                .drive
                .add_new_non_unique_keys_to_identity(
                    self.recipient.id().to_buffer(),
                    vec![key],
                    &BlockInfo::default(),
                    true,
                    None,
                    self.platform_version,
                )
                .expect("expected to add the key to the recipient");
        }

        /// Signs and processes, as the sender, a `keyExchange` document to the recipient's
        /// key `key_id` under `nonce`. Returns the result and the exchange's id. Its
        /// ciphertext and recovery field are random bytes of the sizes the type requires:
        /// consensus reads neither.
        pub(in super::super) async fn send_key_exchange(
            &self,
            key_id: KeyID,
            nonce: IdentityNonce,
        ) -> (StateTransitionExecutionResult, Identifier) {
            let key_exchange_contract = self
                .platform
                .drive
                .cache
                .system_data_contracts
                .load_key_exchange(self.platform_version)
                .expect("expected the key exchange system contract");
            let document_type = key_exchange_contract
                .document_type_for_name(key_exchange::NAME)
                .expect("expected the keyExchange document type");
            let mut rng = StdRng::seed_from_u64(439);
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    self.sender.id(),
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
                Value::Identifier(self.recipient.id().to_buffer()),
            );
            document.set(
                key_exchange::properties::RECIPIENT_KEY_INDEX,
                Value::U32(key_id),
            );
            let exchange_id = document.id();
            let result = self
                .create_of_type(document_type, document, entropy, nonce)
                .await;
            (result, exchange_id)
        }

        /// A profile of the sender whose two payment addresses are valid, to be
        /// created under `nonce`.
        pub(in super::super) fn profile(&self, nonce: IdentityNonce) -> (Document, Bytes32) {
            let (mut document, entropy) = self.random_document("profile", 438, nonce);
            set_valid_profile_payment_addresses(
                &mut document,
                self.dashpay
                    .document_type_for_name("profile")
                    .expect("expected the profile document type"),
            );
            document.set("avatarUrl", "http://test.com/bob.jpg".into());
            (document, entropy)
        }

        pub(in super::super) async fn create(
            &self,
            document_type_name: &str,
            document: Document,
            entropy: Bytes32,
            nonce: IdentityNonce,
        ) -> StateTransitionExecutionResult {
            self.create_of_type(
                self.dashpay
                    .document_type_for_name(document_type_name)
                    .expect("expected the document type"),
                document,
                entropy,
                nonce,
            )
            .await
        }

        /// Creates `document` as a document of `document_type`, which need not be a type of
        /// the DashPay this fixture's protocol version has.
        pub(in super::super) async fn create_of_type(
            &self,
            document_type: DocumentTypeRef<'_>,
            document: Document,
            entropy: Bytes32,
            nonce: IdentityNonce,
        ) -> StateTransitionExecutionResult {
            let transition = BatchTransition::new_document_creation_transition_from_document(
                document,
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
            .expect("expect to create documents batch transition");
            self.process(transition)
        }

        pub(in super::super) async fn replace(
            &self,
            document_type_name: &str,
            document: Document,
            nonce: IdentityNonce,
        ) -> StateTransitionExecutionResult {
            let transition = BatchTransition::new_document_replacement_transition_from_document(
                document,
                self.dashpay
                    .document_type_for_name(document_type_name)
                    .expect("expected the document type"),
                &self.key,
                nonce,
                0,
                None,
                &self.signer,
                self.platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");
            self.process(transition)
        }

        fn process(&self, transition: StateTransition) -> StateTransitionExecutionResult {
            let platform_state = self.platform.state.load();
            let transaction = self.platform.drive.grove.start_transaction();
            let processing_result = self
                .platform
                .platform
                .process_raw_state_transitions(
                    &vec![transition
                        .serialize_to_bytes()
                        .expect("expected documents batch serialized state transition")],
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

    pub(in super::super) fn paid_error(result: StateTransitionExecutionResult) -> ConsensusError {
        let StateTransitionExecutionResult::PaidConsensusError { error, .. } = result else {
            panic!("expected a paid consensus error, got {result:?}");
        };
        error
    }

    fn is_data_trigger_condition_error(error: &ConsensusError) -> bool {
        matches!(
            error,
            ConsensusError::StateError(StateError::DataTriggerError(
                DataTriggerError::DataTriggerConditionError(_)
            ))
        )
    }

    /// A payment address of the given type byte followed by a 20-byte hash.
    fn payment_address(type_byte: u8) -> Value {
        let mut address = vec![type_byte];
        address.extend([0u8; 20]);
        Value::Bytes(address)
    }

    #[tokio::test]
    async fn should_create_a_contact_request_to_another_identity() {
        for fixture in [Fixture::with_triggers(), Fixture::with_dashpay_v3()] {
            let (document, entropy) = fixture.contact_request(fixture.recipient.id(), 48);

            assert_matches!(
                fixture.create("contactRequest", document, entropy, 2).await,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "at protocol version {}",
                fixture.platform_version.protocol_version
            );
        }
    }

    /// The trigger's first check, from protocol version 15 `distinctFrom: "$ownerId"`.
    #[tokio::test]
    async fn should_refuse_a_contact_request_to_oneself() {
        let fixture = Fixture::with_triggers();
        let (document, entropy) = fixture.contact_request(fixture.sender.id(), 48);
        let error = paid_error(fixture.create("contactRequest", document, entropy, 2).await);
        assert!(is_data_trigger_condition_error(&error), "{error:?}");

        let fixture = Fixture::with_dashpay_v3();
        let (document, entropy) = fixture.contact_request(fixture.sender.id(), 48);
        assert_matches!(
            paid_error(fixture.create("contactRequest", document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::DocumentPropertyNotDistinctError(e))
                if e.document_type_name() == "contactRequest"
                    && e.property() == "toUserId"
                    && e.distinct_from() == "$ownerId"
        );
    }

    /// The trigger's second check, from protocol version 15 the `refersTo`
    /// identity declaration on `toUserId`.
    #[tokio::test]
    async fn should_refuse_a_contact_request_to_an_identity_that_does_not_exist() {
        let missing = Identifier::from([0xAB; 32]);

        let fixture = Fixture::with_triggers();
        let (document, entropy) = fixture.contact_request(missing, 48);
        let error = paid_error(fixture.create("contactRequest", document, entropy, 2).await);
        assert!(is_data_trigger_condition_error(&error), "{error:?}");

        let fixture = Fixture::with_dashpay_v3();
        let (document, entropy) = fixture.contact_request(missing, 48);
        assert_matches!(
            paid_error(fixture.create("contactRequest", document, entropy, 2).await),
            ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(e))
                if *e.entity_id() == missing
                    && *e.entity_type() == DocumentPropertyReferenceTarget::Identity
                    && e.path() == "toUserId"
        );
    }

    /// New from protocol version 15: an account label of 50 bytes is within the
    /// schema's 48 to 80 but is not an IV plus whole AES-CBC blocks.
    #[tokio::test]
    async fn should_refuse_an_account_label_that_is_not_an_iv_plus_whole_blocks() {
        let fixture = Fixture::with_triggers();
        let (document, entropy) = fixture.contact_request(fixture.recipient.id(), 50);
        assert_matches!(
            fixture.create("contactRequest", document, entropy, 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        let fixture = Fixture::with_dashpay_v3();
        let (document, entropy) = fixture.contact_request(fixture.recipient.id(), 50);
        assert_matches!(
            paid_error(fixture.create("contactRequest", document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::InvalidEncryptedPropertyShapeError(e))
                if e.property() == "encryptedAccountLabel" && e.actual_length() == 50
        );
    }

    /// New in DashPay v3: a contact request may carry the sender's shielded payment
    /// address for this contact in 64 bytes, with 80 kept for a later encoding.
    #[tokio::test]
    async fn should_create_a_contact_request_carrying_an_encrypted_shielded_address() {
        for length in [64, 80] {
            let fixture = Fixture::with_dashpay_v3();
            let (mut document, entropy) = fixture.contact_request(fixture.recipient.id(), 48);
            document.set("encryptedShieldedAddress", Value::Bytes(vec![9u8; length]));

            assert_matches!(
                fixture.create("contactRequest", document, entropy, 2).await,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "a shielded address field of {length} bytes"
            );
        }
    }

    /// The address is encrypted as the contact key is, so of the schema's 64 to 80
    /// bytes only an IV plus whole AES blocks is accepted.
    #[tokio::test]
    async fn should_refuse_a_shielded_address_that_is_not_an_iv_plus_whole_blocks() {
        let fixture = Fixture::with_dashpay_v3();
        let (mut document, entropy) = fixture.contact_request(fixture.recipient.id(), 48);
        document.set("encryptedShieldedAddress", Value::Bytes(vec![9u8; 70]));

        assert_matches!(
            paid_error(fixture.create("contactRequest", document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::InvalidEncryptedPropertyShapeError(e))
                if e.property() == "encryptedShieldedAddress" && e.actual_length() == 70
        );
    }

    /// Up to protocol version 14 DashPay v2 has no such property.
    #[tokio::test]
    async fn should_refuse_a_shielded_address_before_dashpay_v3() {
        let fixture = Fixture::with_triggers();
        let (mut document, entropy) = fixture.contact_request(fixture.recipient.id(), 48);
        document.set("encryptedShieldedAddress", Value::Bytes(vec![9u8; 64]));

        assert_matches!(
            paid_error(fixture.create("contactRequest", document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::JsonSchemaError(_))
        );
    }

    /// The profile trigger checked both addresses on create and on replace; at
    /// protocol version 15 the rules of DashPay v3 do.
    #[tokio::test]
    async fn should_refuse_a_profile_payment_address_of_an_unknown_type_on_create_and_replace() {
        for (field, rule) in [
            ("corePaymentAddress", "corePaymentAddressType"),
            ("platformPaymentAddress", "platformPaymentAddressType"),
        ] {
            for fixture in [Fixture::with_triggers(), Fixture::with_dashpay_v3()] {
                let protocol_version = fixture.platform_version.protocol_version;
                let expect_refusal = |error: ConsensusError| {
                    if protocol_version <= PROTOCOL_VERSION_WITH_TRIGGERS {
                        assert!(is_data_trigger_condition_error(&error), "{error:?}");
                    } else {
                        assert_matches!(
                            error,
                            ConsensusError::BasicError(
                                BasicError::DocumentPropertyConstraintViolatedError(e)
                            ) if e.document_type_name() == "profile" && e.constraint() == rule
                        );
                    }
                };

                // a refused write is paid for and uses its nonce, so each write
                // takes the next one
                let (mut document, entropy) = fixture.profile(2);
                document.set(field, payment_address(0x02));
                expect_refusal(paid_error(
                    fixture.create("profile", document, entropy, 2).await,
                ));

                let (mut document, entropy) = fixture.profile(3);
                assert_matches!(
                    fixture
                        .create("profile", document.clone(), entropy, 3)
                        .await,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "a profile with valid addresses at protocol version {protocol_version}"
                );
                document.increment_revision().expect("expected a revision");
                document.set(field, payment_address(0xff));
                expect_refusal(paid_error(fixture.replace("profile", document, 4).await));
            }
        }
    }

    /// Both payment addresses are optional. The trigger checked only an address that
    /// is present; at protocol version 15 a missing one reads as 0 in its rule's
    /// `byteAt`, which the rule allows. So a profile without either address or both
    /// is created, and a replace can add them and remove them again.
    #[tokio::test]
    async fn should_accept_a_profile_without_payment_addresses_on_create_and_replace() {
        let omissions: [&[&str]; 3] = [
            &["corePaymentAddress"],
            &["platformPaymentAddress"],
            &["corePaymentAddress", "platformPaymentAddress"],
        ];
        for omitted in omissions {
            for fixture in [Fixture::with_triggers(), Fixture::with_dashpay_v3()] {
                let protocol_version = fixture.platform_version.protocol_version;
                let remove_omitted = |document: &mut Document| {
                    for field in omitted {
                        document
                            .remove(field)
                            .unwrap_or_else(|| panic!("expected the profile to have {field}"));
                    }
                };

                // one profile per identity (the unique `ownerId` index), so the
                // replaces revise the one created without the addresses
                let (mut document, entropy) = fixture.profile(2);
                let with_addresses = document.clone();
                remove_omitted(&mut document);
                assert_matches!(
                    fixture
                        .create("profile", document.clone(), entropy, 2)
                        .await,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "a profile created without {omitted:?} at protocol version {protocol_version}"
                );

                for field in omitted {
                    document.set(
                        field,
                        with_addresses
                            .get(field)
                            .cloned()
                            .expect("expected the address"),
                    );
                }
                document.increment_revision().expect("expected a revision");
                assert_matches!(
                    fixture.replace("profile", document.clone(), 3).await,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "a replace adding {omitted:?} at protocol version {protocol_version}"
                );

                remove_omitted(&mut document);
                document.increment_revision().expect("expected a revision");
                assert_matches!(
                    fixture.replace("profile", document, 4).await,
                    StateTransitionExecutionResult::SuccessfulExecution { .. },
                    "a replace removing {omitted:?} at protocol version {protocol_version}"
                );
            }
        }
    }
}
