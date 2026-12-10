//! What DashPay v4 changes, from protocol version 16: the Platform address a profile
//! publishes, where no state transition credits a `P2pkh` or a `P2sh` Platform address
//! any more, and the hybrid contact request, the document type `contactRequestV2`.
//!
//! - `postQuantumPlatformPaymentAddress` is 33 bytes, a post-quantum address in
//!   storage form: type byte 0x02 (`P2pqkh`) or 0x03 (`P2pqsh`), then the 32-byte
//!   hash. Another type byte is refused by the
//!   `postQuantumPlatformPaymentAddressType` rule (10422), and a value of another
//!   size by the property's schema (10101). It is optional: a profile is created
//!   without it, and a replace adds it, changes it and removes it.
//! - `platformPaymentAddress`, the 21-byte address of the two earlier types, is
//!   as DashPay v3 has it, and the `platformPaymentAddressKept` rule lets a
//!   replace carry the one the stored profile holds, byte for byte, or none. A
//!   create that carries one, and a replace that adds or changes one, is refused
//!   (10422). The upgrade test of the first block of protocol version 16 covers a
//!   profile that holds one: this module's profiles are created at 16 and cannot.
//! - `contactRequestV2` is `contactRequest` with two more required properties,
//!   `kemCiphertext` (1,137 bytes) and `senderRecovery` (60 bytes). A request of the
//!   type without either, or with either at another size, is refused by the schema
//!   (10101). The type is held to what `contactRequest` is held to, apart from the
//!   shape of its three encrypted properties, which declare no `encryptedFor`. Its
//!   unique index is its own. DashPay v3 does not have the type.
//! - `contactRequest` takes no new document (`creationRestrictionMode` 2): a create
//!   of one is refused (10416), paid. The upgrade test of the first block of
//!   protocol version 16 covers the requests stored before it.

use super::dashpay_v3::dashpay_v3_tests::{paid_error, Fixture};
use super::*;

mod dashpay_v4_tests {
    use super::*;
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::state::state_error::StateError;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
    use dpp::document::{Document, DocumentV0Setters};
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::util::ml_kem_768_ecdh_p384;

    const POST_QUANTUM_ADDRESS: &str = "postQuantumPlatformPaymentAddress";
    const EARLIER_ADDRESS: &str = "platformPaymentAddress";
    const CONTACT_REQUEST: &str = "contactRequest";
    const HYBRID_CONTACT_REQUEST: &str = "contactRequestV2";
    const KEM_CIPHERTEXT: &str = "kemCiphertext";
    const SENDER_RECOVERY: &str = "senderRecovery";

    /// The size of a `kemCiphertext`: the ciphertext of an ML-KEM-768 and ECDH P-384 key
    /// encapsulation.
    const KEM_CIPHERTEXT_SIZE: usize = ml_kem_768_ecdh_p384::CIPHERTEXT_SIZE;

    /// The size of a `senderRecovery`: a 12-byte nonce, the 32-byte secret and a 16-byte tag.
    const SENDER_RECOVERY_SIZE: usize = 60;

    /// A hybrid contact request from the fixture's sender to its recipient, to be created
    /// under nonce 2, and the entropy of its id. Its two hybrid properties are
    /// `kem_ciphertext_size` and `sender_recovery_size` bytes, each left out when `None`.
    fn hybrid_contact_request(
        fixture: &Fixture,
        kem_ciphertext_size: Option<usize>,
        sender_recovery_size: Option<usize>,
    ) -> (Document, Bytes32) {
        let (mut document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.recipient_id(), 48, 2);
        for (name, size, byte) in [
            (KEM_CIPHERTEXT, kem_ciphertext_size, 0x4b),
            (SENDER_RECOVERY, sender_recovery_size, 0x5c),
        ] {
            match size {
                Some(size) => document.set(name, Value::Bytes(vec![byte; size])),
                None => {
                    document.remove(name);
                }
            }
        }
        (document, entropy)
    }

    /// A post-quantum Platform address in storage form whose type byte is `type_byte`.
    fn post_quantum_address(type_byte: u8) -> Value {
        let mut address = vec![type_byte];
        address.extend([7u8; 32]);
        Value::Bytes(address)
    }

    /// An address of 21 bytes, a type byte and a 20-byte hash: the form of a Core address, and
    /// of a Platform address of one of the two earlier types.
    fn address_of_21_bytes(type_byte: u8) -> Value {
        let mut address = vec![type_byte];
        address.extend([7u8; 20]);
        Value::Bytes(address)
    }

    fn is_broken_rule(error: &ConsensusError, rule: &str) -> bool {
        matches!(
            error,
            ConsensusError::BasicError(BasicError::DocumentPropertyConstraintViolatedError(e))
                if e.document_type_name() == "profile" && e.constraint() == rule
        )
    }

    /// The two type bytes the rule admits are the storage type bytes of the two address types
    /// a state transition credits from protocol version 16.
    #[test]
    fn should_admit_the_storage_form_of_the_two_post_quantum_address_types() {
        assert_eq!(
            Value::Bytes(PlatformAddress::P2pqkh([7; 32]).to_bytes()),
            post_quantum_address(2)
        );
        assert_eq!(
            Value::Bytes(PlatformAddress::P2pqsh([7; 32]).to_bytes()),
            post_quantum_address(3)
        );
    }

    #[tokio::test]
    async fn should_create_and_replace_a_profile_with_a_post_quantum_platform_address() {
        let fixture = Fixture::latest();
        assert!(fixture.platform_version.protocol_version >= 16);

        let (mut document, entropy) = fixture.profile(2);
        document.set(POST_QUANTUM_ADDRESS, post_quantum_address(2));
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a profile with a P2pqkh address"
        );

        document.increment_revision().expect("expected a revision");
        document.set(POST_QUANTUM_ADDRESS, post_quantum_address(3));
        assert_matches!(
            fixture.replace("profile", document.clone(), 3).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a replace changing the address to a P2pqsh one"
        );

        document.increment_revision().expect("expected a revision");
        document
            .remove(POST_QUANTUM_ADDRESS)
            .expect("expected the profile to have the address");
        assert_matches!(
            fixture.replace("profile", document.clone(), 4).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a replace removing the address"
        );

        document.increment_revision().expect("expected a revision");
        document.set(POST_QUANTUM_ADDRESS, post_quantum_address(2));
        assert_matches!(
            fixture.replace("profile", document, 5).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "a replace adding the address again"
        );
    }

    #[tokio::test]
    async fn should_create_a_profile_without_a_platform_address() {
        let fixture = Fixture::latest();
        let (mut document, entropy) = fixture.profile(2);
        document
            .remove(POST_QUANTUM_ADDRESS)
            .expect("expected the profile to have the address");
        assert!(document.get(EARLIER_ADDRESS).is_none());
        assert_matches!(
            fixture.create("profile", document, entropy, 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// 0x00 and 0x01 are the types that can no longer be credited, 0x04 is no address type,
    /// and a byte left out of a rule reads as 0: the rule holds only for 2 and 3.
    #[tokio::test]
    async fn should_refuse_a_post_quantum_address_of_another_type_on_create_and_replace() {
        const OTHER_TYPES: [u8; 4] = [0x00, 0x01, 0x04, 0xff];
        let fixture = Fixture::latest();

        // a refused write is paid for and uses its nonce, so each write takes the next one
        let mut nonce = 2;
        for type_byte in OTHER_TYPES {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set(POST_QUANTUM_ADDRESS, post_quantum_address(type_byte));
            let error = paid_error(fixture.create("profile", document, entropy, nonce).await);
            assert!(
                is_broken_rule(&error, "postQuantumPlatformPaymentAddressType"),
                "a create with type byte {type_byte:#04x}: {error:?}"
            );
            nonce += 1;
        }

        let (mut document, entropy) = fixture.profile(nonce);
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, nonce)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        for type_byte in OTHER_TYPES {
            nonce += 1;
            document.set(POST_QUANTUM_ADDRESS, post_quantum_address(type_byte));
            let error = paid_error(fixture.replace("profile", document.clone(), nonce).await);
            assert!(
                is_broken_rule(&error, "postQuantumPlatformPaymentAddressType"),
                "a replace with type byte {type_byte:#04x}: {error:?}"
            );
        }
    }

    /// The property takes 33 bytes: an address of the two earlier types does not fit it.
    #[tokio::test]
    async fn should_refuse_a_post_quantum_address_of_21_bytes() {
        let fixture = Fixture::latest();
        for (nonce, type_byte) in (2..).zip([0x01, 0x02]) {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set(POST_QUANTUM_ADDRESS, address_of_21_bytes(type_byte));
            assert_matches!(
                paid_error(fixture.create("profile", document, entropy, nonce).await),
                ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                "21 bytes with type byte {type_byte:#04x}"
            );
        }
    }

    /// No profile gains an address of the two earlier types from protocol version 16: a
    /// create cannot carry one, whatever its type byte and with or without a post-quantum
    /// address beside it, and a replace cannot add one to a profile that holds none.
    #[tokio::test]
    async fn should_refuse_a_new_platform_address_of_the_earlier_types_on_create_and_replace() {
        let fixture = Fixture::latest();

        let mut nonce = 2;
        for (type_byte, with_post_quantum_address) in
            [(0x00, true), (0x01, true), (0x01, false), (0x02, true)]
        {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set(EARLIER_ADDRESS, address_of_21_bytes(type_byte));
            if !with_post_quantum_address {
                document
                    .remove(POST_QUANTUM_ADDRESS)
                    .expect("expected the profile to have the address");
            }
            let error = paid_error(fixture.create("profile", document, entropy, nonce).await);
            assert!(
                is_broken_rule(&error, "platformPaymentAddressKept"),
                "a create with an address of type byte {type_byte:#04x}: {error:?}"
            );
            nonce += 1;
        }

        let (mut document, entropy) = fixture.profile(nonce);
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, nonce)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        document.set(EARLIER_ADDRESS, address_of_21_bytes(0x01));
        let error = paid_error(fixture.replace("profile", document, nonce + 1).await);
        assert!(
            is_broken_rule(&error, "platformPaymentAddressKept"),
            "{error:?}"
        );
    }

    /// The Core address is as DashPay v3 has it: 21 bytes whose type byte is 0x00 or 0x01, and
    /// optional. The type bytes of the post-quantum Platform addresses are not Core's.
    #[tokio::test]
    async fn should_hold_the_core_payment_address_to_its_two_types_as_before() {
        let fixture = Fixture::latest();

        let mut nonce = 2;
        for type_byte in [0x02, 0x03, 0xff] {
            let (mut document, entropy) = fixture.profile(nonce);
            document.set("corePaymentAddress", address_of_21_bytes(type_byte));
            let error = paid_error(fixture.create("profile", document, entropy, nonce).await);
            assert!(
                is_broken_rule(&error, "corePaymentAddressType"),
                "a create with Core type byte {type_byte:#04x}: {error:?}"
            );
            nonce += 1;
        }

        let (mut document, entropy) = fixture.profile(nonce);
        document.set("corePaymentAddress", address_of_21_bytes(0x00));
        assert_matches!(
            fixture
                .create("profile", document.clone(), entropy, nonce)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        document.set("corePaymentAddress", address_of_21_bytes(0x01));
        assert_matches!(
            fixture
                .replace("profile", document.clone(), nonce + 1)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        document.increment_revision().expect("expected a revision");
        document
            .remove("corePaymentAddress")
            .expect("expected the profile to have the Core address");
        assert_matches!(
            fixture.replace("profile", document, nonce + 2).await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// A hybrid contact request carries both hybrid properties at their sizes. Consensus
    /// takes any bytes of those sizes: like every ciphertext, whether they are a ciphertext
    /// for the key `recipientKeyIndex` names cannot be checked on chain.
    #[tokio::test]
    async fn should_create_a_hybrid_contact_request() {
        let fixture = Fixture::latest();
        assert!(fixture.platform_version.protocol_version >= 16);
        assert_eq!(KEM_CIPHERTEXT_SIZE, 1137);

        let (mut document, entropy) = hybrid_contact_request(
            &fixture,
            Some(KEM_CIPHERTEXT_SIZE),
            Some(SENDER_RECOVERY_SIZE),
        );
        document.set("encryptedShieldedAddress", Value::Bytes(vec![9u8; 64]));
        assert_matches!(
            fixture
                .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// Both hybrid properties are required: the ciphertext alone would be a request its
    /// sender cannot read again, the recovery field alone a secret that encapsulates
    /// nothing, and a request with neither is not a hybrid request.
    #[tokio::test]
    async fn should_refuse_a_hybrid_contact_request_without_a_hybrid_property() {
        for (kem_ciphertext_size, sender_recovery_size) in [
            (Some(KEM_CIPHERTEXT_SIZE), None),
            (None, Some(SENDER_RECOVERY_SIZE)),
            (None, None),
        ] {
            let fixture = Fixture::latest();
            let (document, entropy) =
                hybrid_contact_request(&fixture, kem_ciphertext_size, sender_recovery_size);
            assert_matches!(
                paid_error(
                    fixture
                        .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                        .await
                ),
                ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                "kemCiphertext {kem_ciphertext_size:?}, senderRecovery {sender_recovery_size:?}"
            );
        }
    }

    /// Each hybrid property has one size. A byte short and a byte long are refused, and so
    /// are an ML-KEM-768 ciphertext without its P-384 point, an ML-KEM-1024 ciphertext, and
    /// a recovery field without its tag.
    #[tokio::test]
    async fn should_refuse_a_hybrid_property_of_another_size() {
        for (kem_ciphertext_size, sender_recovery_size) in [
            (KEM_CIPHERTEXT_SIZE - 1, SENDER_RECOVERY_SIZE),
            (KEM_CIPHERTEXT_SIZE + 1, SENDER_RECOVERY_SIZE),
            (1088, SENDER_RECOVERY_SIZE),
            (1568, SENDER_RECOVERY_SIZE),
            (0, SENDER_RECOVERY_SIZE),
            (KEM_CIPHERTEXT_SIZE, SENDER_RECOVERY_SIZE - 1),
            (KEM_CIPHERTEXT_SIZE, SENDER_RECOVERY_SIZE + 1),
            (KEM_CIPHERTEXT_SIZE, 44),
            (KEM_CIPHERTEXT_SIZE, 0),
        ] {
            let fixture = Fixture::latest();
            let (document, entropy) = hybrid_contact_request(
                &fixture,
                Some(kem_ciphertext_size),
                Some(sender_recovery_size),
            );
            assert_matches!(
                paid_error(
                    fixture
                        .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                        .await
                ),
                ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                "kemCiphertext of {kem_ciphertext_size} bytes, senderRecovery of \
                 {sender_recovery_size} bytes"
            );
        }
    }

    /// The hybrid type is held to the recipient checks of `contactRequest`: a request goes to
    /// an identity that exists and is not its writer.
    #[tokio::test]
    async fn should_refuse_a_hybrid_contact_request_to_oneself_or_to_nobody() {
        let fixture = Fixture::latest();
        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.sender_id(), 48, 2);
        assert_matches!(
            paid_error(
                fixture
                    .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                    .await
            ),
            ConsensusError::BasicError(BasicError::DocumentPropertyNotDistinctError(e))
                if e.property() == "toUserId"
        );

        let fixture = Fixture::latest();
        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, Identifier::from([0x77; 32]), 48, 2);
        assert_matches!(
            paid_error(
                fixture
                    .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                    .await
            ),
            ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_))
        );
    }

    /// The encrypted properties of a hybrid request declare no `encryptedFor`, whose one
    /// scheme is the secp256k1 key exchange. Consensus therefore holds them to their sizes
    /// and not to an IV and whole AES blocks: a 50-byte account label, which the
    /// `contactRequest` of DashPay v3 refuses, is stored. A reader fails on it as on any
    /// other bytes that are no ciphertext.
    #[tokio::test]
    async fn should_hold_the_encrypted_properties_of_a_hybrid_request_to_their_sizes_alone() {
        let before = Fixture::with_dashpay_v3();
        let (document, entropy) = before.contact_request(before.recipient_id(), 50);
        assert_matches!(
            paid_error(before.create(CONTACT_REQUEST, document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::InvalidEncryptedPropertyShapeError(e))
                if e.property() == "encryptedAccountLabel" && e.actual_length() == 50
        );

        let fixture = Fixture::latest();
        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.recipient_id(), 50, 2);
        assert_matches!(
            fixture
                .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        // Outside the sizes the schema refuses it.
        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.recipient_id(), 81, 3);
        assert_matches!(
            paid_error(
                fixture
                    .create(HYBRID_CONTACT_REQUEST, document, entropy, 3)
                    .await
            ),
            ConsensusError::BasicError(BasicError::JsonSchemaError(_))
        );
    }

    /// The unique index over the sender, the recipient and the account reference is the
    /// type's own: a second hybrid request to a contact under the same account reference is
    /// refused. That a hybrid request does not collide with a `contactRequest` stored to the
    /// same contact before protocol version 16 is in the upgrade test of its first block.
    #[tokio::test]
    async fn should_hold_a_hybrid_contact_request_to_a_unique_index_of_its_own() {
        let fixture = Fixture::latest();

        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.recipient_id(), 48, 2);
        assert_matches!(
            fixture
                .create(HYBRID_CONTACT_REQUEST, document, entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.recipient_id(), 48, 3);
        assert_matches!(
            paid_error(
                fixture
                    .create(HYBRID_CONTACT_REQUEST, document, entropy, 3)
                    .await
            ),
            ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_))
        );
    }

    /// From protocol version 16 a contact request is a hybrid one: `contactRequest` stays in
    /// the contract and takes no new document. The refusal is paid for and uses the nonce,
    /// and the same sender then writes a hybrid request to the same contact.
    #[tokio::test]
    async fn should_refuse_a_new_contact_request_of_the_earlier_type() {
        let fixture = Fixture::latest();
        let (document, entropy) = fixture.contact_request(fixture.recipient_id(), 48);
        assert_matches!(
            paid_error(fixture.create(CONTACT_REQUEST, document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::DocumentCreationNotAllowedError(e))
                if e.document_type_name() == CONTACT_REQUEST
                    && e.creation_restriction_mode()
                        == CreationRestrictionMode::NoCreationAllowed
        );

        let (document, entropy) =
            fixture.contact_request_of(HYBRID_CONTACT_REQUEST, fixture.recipient_id(), 48, 3);
        assert_matches!(
            fixture
                .create(HYBRID_CONTACT_REQUEST, document, entropy, 3)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// At protocol version 15 DashPay is v3, which does not have the hybrid type. A create
    /// of it, built against DashPay v4, names a type the contract does not have, which is
    /// refused unpaid like any other.
    #[tokio::test]
    async fn should_refuse_a_hybrid_contact_request_before_dashpay_v4() {
        let fixture = Fixture::with_dashpay_v3();
        let dashpay_v4 =
            load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
                .expect("DashPay v4");
        let hybrid_type = dashpay_v4
            .document_type_for_name(HYBRID_CONTACT_REQUEST)
            .expect("DashPay v4 has the hybrid type");

        let (mut document, entropy) = fixture.contact_request(fixture.recipient_id(), 48);
        document.set(
            KEM_CIPHERTEXT,
            Value::Bytes(vec![0x4b; KEM_CIPHERTEXT_SIZE]),
        );
        document.set(
            SENDER_RECOVERY,
            Value::Bytes(vec![0x5c; SENDER_RECOVERY_SIZE]),
        );
        document
            .set_id_for_creation(hybrid_type, &entropy.0, 2, fixture.platform_version)
            .expect("expected to set the document id");

        assert_matches!(
            fixture
                .create_of_type(hybrid_type, document, entropy, 2)
                .await,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                BasicError::InvalidDocumentTypeError(e)
            )) if e.document_type() == HYBRID_CONTACT_REQUEST
        );
    }
}
