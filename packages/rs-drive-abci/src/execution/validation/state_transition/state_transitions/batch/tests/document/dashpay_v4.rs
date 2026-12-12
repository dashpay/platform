//! What DashPay v4 changes, from protocol version 16: the Platform address a profile
//! publishes, where no state transition credits a `P2pkh` or a `P2sh` Platform address
//! any more, and the contact request that names a key exchange, the document type
//! `contactRequestV2`.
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
//! - `contactRequestV2` is `contactRequest` without its two key indexes and with one more
//!   required property, `keyExchangeId`: the id of a `keyExchange` document of the key
//!   exchange system contract between the request's writer and its recipient, written by
//!   either of them. A request without it is refused by the schema (10101); one that names
//!   no document, or an exchange of other identities, is refused by the reference. The
//!   type is held to what `contactRequest` is held to, apart from the shape of its three
//!   encrypted properties, which declare no `encryptedFor`. Its unique index is its own.
//!   DashPay v3 does not have the type.
//! - `contactRequest` takes no new document (`creationRestrictionMode` 2): a create
//!   of one is refused (10416), paid where a block holds it. The upgrade test of the first block of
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
    use dpp::prelude::IdentityNonce;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

    const POST_QUANTUM_ADDRESS: &str = "postQuantumPlatformPaymentAddress";
    const EARLIER_ADDRESS: &str = "platformPaymentAddress";
    const CONTACT_REQUEST: &str = "contactRequest";
    const CONTACT_REQUEST_V2: &str = "contactRequestV2";
    const KEY_EXCHANGE_ID: &str = "keyExchangeId";

    /// A `contactRequestV2` from the fixture's sender to its recipient that names the
    /// exchange `key_exchange_id`, to be created under `nonce`, and the entropy of its id.
    fn contact_request_v2(
        fixture: &Fixture,
        key_exchange_id: Identifier,
        nonce: IdentityNonce,
    ) -> (Document, Bytes32) {
        let (mut document, entropy) =
            fixture.contact_request_of(CONTACT_REQUEST_V2, fixture.recipient_id(), 48, nonce);
        document.set(
            KEY_EXCHANGE_ID,
            Value::Identifier(key_exchange_id.to_buffer()),
        );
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

    /// A contact request names a key exchange between its writer and its recipient. Either
    /// of the two may have written the exchange: the one who makes first contact writes it,
    /// and the answer names the same document.
    #[tokio::test]
    async fn should_create_a_contact_request_that_names_a_key_exchange_in_either_direction() {
        for written_by_the_sender in [true, false] {
            let fixture = Fixture::latest();
            assert!(fixture.platform_version.protocol_version >= 16);
            let (owner, to_user_id) = if written_by_the_sender {
                (fixture.sender_id(), fixture.recipient_id())
            } else {
                (fixture.recipient_id(), fixture.sender_id())
            };
            let exchange = fixture.store_key_exchange(owner, to_user_id, 0x4b);

            let (mut document, entropy) = contact_request_v2(&fixture, exchange, 2);
            document.set("encryptedShieldedAddress", Value::Bytes(vec![9u8; 64]));
            assert_matches!(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 2)
                    .await,
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                "exchange written by the sender: {written_by_the_sender}"
            );
        }
    }

    /// A first contact through consensus alone: the sender writes a key exchange to the
    /// recipient's key bound to `keyExchange` in one state transition, and its
    /// `contactRequestV2` names that exchange in the next.
    #[tokio::test]
    async fn should_create_a_contact_request_naming_an_exchange_its_sender_created_before() {
        let fixture = Fixture::latest();
        fixture.add_recipient_key_exchange_key(2);

        let (result, exchange) = fixture.send_key_exchange(2, 2).await;
        assert_matches!(
            result,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "the key exchange"
        );

        let (document, entropy) = contact_request_v2(&fixture, exchange, 3);
        assert_matches!(
            fixture
                .create(CONTACT_REQUEST_V2, document, entropy, 3)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. },
            "the contact request that names it"
        );
    }

    /// The exchange is required, and the type has no key indexes: the exchange names the
    /// key. A request without `keyExchangeId`, and one with a key index, is refused by the
    /// schema.
    #[tokio::test]
    async fn should_refuse_a_contact_request_v2_without_an_exchange_or_with_a_key_index() {
        let fixture = Fixture::latest();
        let exchange =
            fixture.store_key_exchange(fixture.sender_id(), fixture.recipient_id(), 0x4b);

        let (mut document, entropy) = contact_request_v2(&fixture, exchange, 2);
        document.remove(KEY_EXCHANGE_ID);
        assert_matches!(
            paid_error(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 2)
                    .await
            ),
            ConsensusError::BasicError(BasicError::JsonSchemaError(_))
        );

        for (nonce, key_index) in [(3, "senderKeyIndex"), (4, "recipientKeyIndex")] {
            let (mut document, entropy) = contact_request_v2(&fixture, exchange, nonce);
            document.set(key_index, Value::U32(1));
            assert_matches!(
                paid_error(
                    fixture
                        .create(CONTACT_REQUEST_V2, document, entropy, nonce)
                        .await
                ),
                ConsensusError::BasicError(BasicError::JsonSchemaError(_)),
                "{key_index}"
            );
        }
    }

    /// The exchange a request names must be in state and be between the request's writer
    /// and its recipient. An id that names no exchange, and an exchange one of the two made
    /// with a third identity, or two other identities made, is refused, paid: a request
    /// cannot borrow someone else's exchange.
    #[tokio::test]
    async fn should_refuse_a_contact_request_naming_no_exchange_or_one_of_other_identities() {
        let third = Identifier::from([0x77; 32]);
        let fourth = Identifier::from([0x78; 32]);

        let fixture = Fixture::latest();
        let (document, entropy) = contact_request_v2(&fixture, Identifier::from([0x99; 32]), 2);
        assert_matches!(
            paid_error(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 2)
                    .await
            ),
            ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_)),
            "an id that names no document"
        );

        let fixture = Fixture::latest();
        for (nonce, seed, owner, to_user_id) in [
            (2, 0x51, fixture.sender_id(), third),
            (3, 0x52, third, fixture.recipient_id()),
            (4, 0x53, third, fixture.sender_id()),
            (5, 0x54, fixture.recipient_id(), third),
            (6, 0x55, third, fourth),
        ] {
            let exchange = fixture.store_key_exchange(owner, to_user_id, seed);
            let (document, entropy) = contact_request_v2(&fixture, exchange, nonce);
            assert_matches!(
                paid_error(
                    fixture
                        .create(CONTACT_REQUEST_V2, document, entropy, nonce)
                        .await
                ),
                ConsensusError::StateError(StateError::ReferencedDocumentPropertyMismatchError(_)),
                "an exchange {owner} wrote to {to_user_id}"
            );
        }

        // The pair's own exchange is then taken.
        let exchange =
            fixture.store_key_exchange(fixture.recipient_id(), fixture.sender_id(), 0x56);
        let (document, entropy) = contact_request_v2(&fixture, exchange, 7);
        assert_matches!(
            fixture
                .create(CONTACT_REQUEST_V2, document, entropy, 7)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// The type is held to the recipient checks of `contactRequest`: a request goes to an
    /// identity that exists and is not its writer.
    #[tokio::test]
    async fn should_refuse_a_contact_request_v2_to_oneself_or_to_nobody() {
        let fixture = Fixture::latest();
        let (document, entropy) =
            fixture.contact_request_of(CONTACT_REQUEST_V2, fixture.sender_id(), 48, 2);
        assert_matches!(
            paid_error(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 2)
                    .await
            ),
            ConsensusError::BasicError(BasicError::DocumentPropertyNotDistinctError(e))
                if e.property() == "toUserId"
        );

        let fixture = Fixture::latest();
        let nobody = Identifier::from([0x77; 32]);
        let exchange = fixture.store_key_exchange(fixture.sender_id(), nobody, 0x4b);
        let (mut document, entropy) = fixture.contact_request_of(CONTACT_REQUEST_V2, nobody, 48, 2);
        document.set(KEY_EXCHANGE_ID, Value::Identifier(exchange.to_buffer()));
        assert_matches!(
            paid_error(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 2)
                    .await
            ),
            ConsensusError::StateError(StateError::ReferencedEntityNotFoundError(_))
        );
    }

    /// The encrypted properties of a `contactRequestV2` declare no `encryptedFor`, whose one
    /// scheme is the secp256k1 key exchange. Consensus therefore holds them to their sizes
    /// and not to an IV and whole AES blocks: a 50-byte account label, which the
    /// `contactRequest` of DashPay v3 refuses, is stored. A reader fails on it as on any
    /// other bytes that are no ciphertext.
    #[tokio::test]
    async fn should_hold_the_encrypted_properties_of_a_contact_request_v2_to_their_sizes_alone() {
        let before = Fixture::with_dashpay_v3();
        let (document, entropy) = before.contact_request(before.recipient_id(), 50);
        assert_matches!(
            paid_error(before.create(CONTACT_REQUEST, document, entropy, 2).await),
            ConsensusError::BasicError(BasicError::InvalidEncryptedPropertyShapeError(e))
                if e.property() == "encryptedAccountLabel" && e.actual_length() == 50
        );

        let fixture = Fixture::latest();
        let exchange =
            fixture.store_key_exchange(fixture.sender_id(), fixture.recipient_id(), 0x4b);
        let (mut document, entropy) = contact_request_v2(&fixture, exchange, 2);
        document.set("encryptedAccountLabel", Value::Bytes(vec![8u8; 50]));
        assert_matches!(
            fixture
                .create(CONTACT_REQUEST_V2, document, entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        // Outside the sizes the schema refuses it.
        let (mut document, entropy) = contact_request_v2(&fixture, exchange, 3);
        document.set("encryptedAccountLabel", Value::Bytes(vec![8u8; 81]));
        assert_matches!(
            paid_error(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 3)
                    .await
            ),
            ConsensusError::BasicError(BasicError::JsonSchemaError(_))
        );
    }

    /// The unique index over the sender, the recipient and the account reference is the
    /// type's own: a second request to a contact under the same account reference is
    /// refused, though it names the same exchange. That a `contactRequestV2` does not collide
    /// with a `contactRequest` stored to the same contact before protocol version 16 is in
    /// the upgrade test of its first block.
    #[tokio::test]
    async fn should_hold_a_contact_request_v2_to_a_unique_index_of_its_own() {
        let fixture = Fixture::latest();
        let exchange =
            fixture.store_key_exchange(fixture.sender_id(), fixture.recipient_id(), 0x4b);

        let (document, entropy) = contact_request_v2(&fixture, exchange, 2);
        assert_matches!(
            fixture
                .create(CONTACT_REQUEST_V2, document, entropy, 2)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        let (document, entropy) = contact_request_v2(&fixture, exchange, 3);
        assert_matches!(
            paid_error(
                fixture
                    .create(CONTACT_REQUEST_V2, document, entropy, 3)
                    .await
            ),
            ConsensusError::StateError(StateError::DuplicateUniqueIndexError(_))
        );
    }

    /// From protocol version 16 a contact request is a `contactRequestV2`: `contactRequest`
    /// stays in the contract and takes no new document. check_tx refuses such a create
    /// before it reaches a block; a block that holds one anyway refuses it there, paid and
    /// using the nonce, and the same sender then writes a `contactRequestV2` to the same
    /// contact.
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

        let exchange =
            fixture.store_key_exchange(fixture.sender_id(), fixture.recipient_id(), 0x4b);
        let (document, entropy) = contact_request_v2(&fixture, exchange, 3);
        assert_matches!(
            fixture
                .create(CONTACT_REQUEST_V2, document, entropy, 3)
                .await,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
    }

    /// At protocol version 15 DashPay is v3, which does not have the type. A create of it,
    /// built against DashPay v4, names a type the contract does not have, which is refused
    /// unpaid like any other.
    #[tokio::test]
    async fn should_refuse_a_contact_request_v2_before_dashpay_v4() {
        let fixture = Fixture::with_dashpay_v3();
        let dashpay_v4 =
            load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
                .expect("DashPay v4");
        let v2_type = dashpay_v4
            .document_type_for_name(CONTACT_REQUEST_V2)
            .expect("DashPay v4 has the type");

        let (mut document, entropy) = fixture.contact_request(fixture.recipient_id(), 48);
        document.remove("senderKeyIndex");
        document.remove("recipientKeyIndex");
        document.set(KEY_EXCHANGE_ID, Value::Identifier([0x4b; 32]));
        document
            .set_id_for_creation(v2_type, &entropy.0, 2, fixture.platform_version)
            .expect("expected to set the document id");

        assert_matches!(
            fixture.create_of_type(v2_type, document, entropy, 2).await,
            StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                BasicError::InvalidDocumentTypeError(e)
            )) if e.document_type() == CONTACT_REQUEST_V2
        );
    }
}
