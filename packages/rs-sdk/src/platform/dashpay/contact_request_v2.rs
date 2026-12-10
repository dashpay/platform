//! DashPay contact requests that name a key exchange: telling one from a classical request,
//! and the key of one.
//!
//! A classical contact request (DIP-15) encrypts its private fields under the shared key of a
//! secp256k1 key exchange between a key of the sender and a key of the recipient. Whoever can
//! recover a secp256k1 private key from its public key reads it.
//!
//! From protocol version 16 DashPay (v4) has a contact request of another document type,
//! `contactRequestV2`. It carries no key exchange of its own. Its required `keyExchangeId`
//! names a `keyExchange` document of the key exchange system contract between its sender and
//! its recipient, written by either of the two, and consensus refuses a request that names
//! none. The exchange holds the ciphertext of an ML-KEM-768 and ECDH P-384 key encapsulation,
//! and both identities have its secret (see [`key_exchange`](crate::platform::key_exchange)).
//!
//! The request key takes the place of the DIP-15 shared key. It is the key of this use of the
//! exchange: the secret, the exchange's id, the DashPay contract, the document type
//! `contactRequestV2` and the request's sender enter it, so the request Alice writes to Bob
//! and the one Bob writes back over the same exchange have two keys. `encryptedPublicKey`,
//! `encryptedAccountLabel` and `encryptedShieldedAddress` keep their formats, so
//! `platform_encryption`'s `decrypt_extended_public_key`, `decrypt_account_label` and
//! `decrypt_shielded_address` read them under it. A `contactRequestV2` has neither
//! `senderKeyIndex` nor `recipientKeyIndex`: the exchange names the key that was encapsulated
//! to.
//!
//! `contactRequest` keeps the requests already stored and takes no new one, and a wallet
//! lists its contacts from both types.
//!
//! * [`ContactRequestKind`] says which kind a stored request is, and names the document type
//!   of each kind.
//! * [`contact_request_key_exchange_id`] reads the exchange a request names, and
//!   [`contact_request_v2_key`] gives the request key from that exchange's secret, to the
//!   sender and to the recipient alike.
//!
//! A request is built on an exchange by [`EcdhProvider::KeyExchange`].
//!
//! The formula is in `platform_encryption` (its `key_exchange` module), a new composition
//! that has not been reviewed by a cryptographer.
//!
//! [`EcdhProvider::KeyExchange`]: super::EcdhProvider::KeyExchange

use super::dashpay_contract_id;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use platform_encryption::key_exchange_use_key;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// The DashPay document type of a classical contact request.
pub(super) const CONTACT_REQUEST: &str = "contactRequest";

/// The DashPay document type of a contact request that names a key exchange. DashPay has it
/// from v4, at protocol version 16.
pub const CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME: &str = "contactRequestV2";

/// The property of a `contactRequestV2` that names its key exchange. The type requires it
/// and `contactRequest` does not take it.
pub(super) const KEY_EXCHANGE_ID: &str = "keyExchangeId";

/// How the encrypted properties of a contact request are keyed. Each kind is a document type
/// of DashPay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactRequestKind {
    /// A `contactRequest`, under the DIP-15 shared key: the secp256k1 key exchange of the
    /// sender's key `senderKeyIndex` and the recipient's key `recipientKeyIndex`.
    Classical,
    /// A `contactRequestV2`, under the key of its use of the key exchange its
    /// `keyExchangeId` names.
    KeyExchange,
}

impl ContactRequestKind {
    /// The DashPay document type the requests of this kind are documents of, which a query
    /// for them names.
    pub fn document_type_name(self) -> &'static str {
        match self {
            ContactRequestKind::Classical => CONTACT_REQUEST,
            ContactRequestKind::KeyExchange => CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
        }
    }

    /// The kind of the contact request `document`, for a caller that holds a request and not
    /// the name of the type it was read as: it names a key exchange when it carries
    /// `keyExchangeId`.
    pub fn of(document: &Document) -> Self {
        Self::of_properties(document.properties())
    }

    /// The kind of the contact request whose properties these are: they hold `keyExchangeId`
    /// in a `contactRequestV2`, which requires it, and never in a `contactRequest`, which
    /// does not take it, so the properties of a stored request tell its type.
    pub fn of_properties(properties: &BTreeMap<String, Value>) -> Self {
        if properties.contains_key(KEY_EXCHANGE_ID) {
            ContactRequestKind::KeyExchange
        } else {
            ContactRequestKind::Classical
        }
    }
}

/// Whether `dashpay`, a DashPay contract, has contact requests that name a key exchange: the
/// document type `contactRequestV2` with its `keyExchangeId`. It comes with DashPay v4 at
/// protocol version 16.
///
/// The contract is asked here alone, so the SDK, which refuses to build such a request
/// against a contract without the type, and a wallet that reads the network's contract to
/// choose the kind of request it sends cannot come to differ on what the type is.
pub fn dashpay_contact_requests_name_a_key_exchange(dashpay: &DataContract) -> bool {
    dashpay
        .document_type_for_name(CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
        .is_ok_and(names_a_key_exchange)
}

/// Whether `contact_request_document_type` has the property that names a key exchange: it
/// is `contactRequestV2`, since `contactRequest` has none.
pub(super) fn names_a_key_exchange(contact_request_document_type: DocumentTypeRef) -> bool {
    contact_request_document_type
        .properties()
        .contains_key(KEY_EXCHANGE_ID)
}

/// Why the key exchange of a contact request could not be read.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ContactRequestKeyExchangeError {
    /// The request carries no `keyExchangeId`: it is a classical request, whose key is the
    /// DIP-15 shared key.
    #[error("the contact request is a classical one: it names no key exchange")]
    Classical,
    /// The request's `keyExchangeId` is not an identifier.
    #[error("keyExchangeId of the contact request is malformed: {0}")]
    InvalidKeyExchangeId(String),
}

impl From<ContactRequestKeyExchangeError> for crate::Error {
    fn from(error: ContactRequestKeyExchangeError) -> Self {
        crate::Error::Generic(error.to_string())
    }
}

/// The id of the key exchange the contact request `document` names: of a `keyExchange`
/// document of the key exchange contract, between the request's sender and its recipient.
/// Consensus stores no `contactRequestV2` that names another document or none.
pub fn contact_request_key_exchange_id(
    document: &Document,
) -> Result<Identifier, ContactRequestKeyExchangeError> {
    document
        .properties()
        .get(KEY_EXCHANGE_ID)
        .ok_or(ContactRequestKeyExchangeError::Classical)?
        .to_identifier()
        .map_err(|e| ContactRequestKeyExchangeError::InvalidKeyExchangeId(e.to_string()))
}

/// The key of the contact request `document`, a `contactRequestV2`: the key that decrypts its
/// `encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress`. It is the
/// same for the request's sender and its recipient.
///
/// `shared_secret` is the secret of the key exchange the request names
/// ([`contact_request_key_exchange_id`]), which the exchange's writer opens from the
/// exchange's `senderRecovery` and the other party decapsulates, whichever of the two sent
/// this request.
///
/// The secret of another exchange gives a key and no error. It shows when the fields do not
/// decrypt: the caller checks that `encryptedPublicKey` decrypts to a well-formed 69-byte
/// key, as it does for a classical request.
pub fn contact_request_v2_key(
    document: &Document,
    shared_secret: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>, ContactRequestKeyExchangeError> {
    let key_exchange_id = contact_request_key_exchange_id(document)?;
    Ok(contact_request_v2_key_of(
        &document.owner_id(),
        &key_exchange_id,
        shared_secret,
    ))
}

/// [`contact_request_v2_key`] for a caller that holds the parts of a request and not its
/// document: the key of the `contactRequestV2` that `sender_id` writes naming the key
/// exchange `key_exchange_id`, whose secret is `shared_secret`.
pub fn contact_request_v2_key_of(
    sender_id: &Identifier,
    key_exchange_id: &Identifier,
    shared_secret: &[u8; 32],
) -> Zeroizing<[u8; 32]> {
    request_key(
        shared_secret,
        key_exchange_id,
        &dashpay_contract_id(),
        sender_id,
    )
}

/// The key of the `contactRequestV2` that `sender_id` writes in the DashPay contract
/// `dashpay_contract_id`, naming the key exchange `key_exchange_id` whose secret is
/// `shared_secret`.
pub(super) fn request_key(
    shared_secret: &[u8; 32],
    key_exchange_id: &Identifier,
    dashpay_contract_id: &Identifier,
    sender_id: &Identifier,
) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(key_exchange_use_key(
        shared_secret,
        key_exchange_id.as_bytes(),
        dashpay_contract_id.as_bytes(),
        CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
        sender_id.as_bytes(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::document::DocumentV0;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use platform_encryption::{decrypt_extended_public_key, encrypt_extended_public_key};

    const ALICE: [u8; 32] = [1; 32];
    const BOB: [u8; 32] = [2; 32];
    const SHARED_SECRET: [u8; 32] = [5; 32];
    const KEY_EXCHANGE: [u8; 32] = [6; 32];

    // The keys of the two requests over the exchange `06…06` with the secret `05…05`: the one
    // `01…01` writes and the one `02…02` writes. Computed outside Rust with Python's hashlib:
    // SHA-256("Dash/KeyExchange/v1/use" || secret || exchange id || DashPay contract id
    //         || u32le(16) || "contactRequestV2" || sender id).
    const ALICE_REQUEST_KEY: &str =
        "eb3f61bbc8f65505a338d1535ae51464a0cabadec557329f90b3b54124cd1167";
    const BOB_REQUEST_KEY: &str =
        "c7bd3cf78491afb9cf79ea14de1b73e1177c73a4b511018227fb14f38330c4a3";

    fn dashpay(protocol_version: u32) -> DataContract {
        load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(protocol_version).expect("a known protocol version"),
        )
        .expect("the DashPay contract loads")
    }

    fn request(sender: [u8; 32], recipient: [u8; 32], extra: &[(&str, Value)]) -> Document {
        let mut properties = BTreeMap::from([
            ("toUserId".to_string(), Value::Identifier(recipient)),
            ("accountReference".to_string(), Value::U32(0)),
        ]);
        for (name, value) in extra {
            properties.insert(name.to_string(), value.clone());
        }
        Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::new([9; 32]),
            owner_id: Identifier::new(sender),
            properties,
            revision: None,
            created_at: None,
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: None,
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
        })
    }

    fn request_v2(sender: [u8; 32], recipient: [u8; 32]) -> Document {
        request(
            sender,
            recipient,
            &[(KEY_EXCHANGE_ID, Value::Identifier(KEY_EXCHANGE))],
        )
    }

    /// The request key is the pinned one, and the two requests over one exchange, Alice's to
    /// Bob and Bob's back, have two keys, each the same for both of them.
    #[test]
    fn should_key_the_two_requests_over_one_exchange_apart() {
        let alices = contact_request_v2_key(&request_v2(ALICE, BOB), &SHARED_SECRET)
            .expect("the request names an exchange");
        let bobs = contact_request_v2_key(&request_v2(BOB, ALICE), &SHARED_SECRET)
            .expect("the request names an exchange");
        assert_eq!(hex::encode(*alices), ALICE_REQUEST_KEY);
        assert_eq!(hex::encode(*bobs), BOB_REQUEST_KEY);
        assert_eq!(
            *contact_request_v2_key_of(
                &Identifier::new(ALICE),
                &Identifier::new(KEY_EXCHANGE),
                &SHARED_SECRET
            ),
            *alices
        );

        // The recipient is not an input: the exchange already binds the pair
        let alices_to_another = contact_request_v2_key(&request_v2(ALICE, [3; 32]), &SHARED_SECRET)
            .expect("the request names an exchange");
        assert_eq!(*alices_to_another, *alices);

        // Another exchange and another secret give another key
        let another_exchange =
            request(ALICE, BOB, &[(KEY_EXCHANGE_ID, Value::Identifier([7; 32]))]);
        assert_ne!(
            *contact_request_v2_key(&another_exchange, &SHARED_SECRET).expect("an exchange"),
            *alices
        );
        assert_ne!(
            *contact_request_v2_key(&request_v2(ALICE, BOB), &[4; 32]).expect("an exchange"),
            *alices
        );
    }

    /// The fields of a `contactRequestV2` are the classical ones under the request key.
    #[test]
    fn should_decrypt_the_fields_of_a_request_under_its_key() {
        let key = contact_request_v2_key(&request_v2(ALICE, BOB), &SHARED_SECRET)
            .expect("the request names an exchange");
        let xpub = [0x33u8; 69];
        let encrypted = encrypt_extended_public_key(&key, &[0x11; 16], &xpub);
        assert_eq!(encrypted.len(), 96);
        assert_eq!(
            decrypt_extended_public_key(&key, &encrypted).expect("the field decrypts"),
            xpub
        );
        let bobs = contact_request_v2_key(&request_v2(BOB, ALICE), &SHARED_SECRET)
            .expect("the request names an exchange");
        assert_ne!(
            decrypt_extended_public_key(&bobs, &encrypted).ok(),
            Some(xpub.to_vec())
        );
    }

    #[test]
    fn should_tell_a_classical_request_from_one_that_names_a_key_exchange() {
        let classical = request(
            ALICE,
            BOB,
            &[
                ("senderKeyIndex", Value::U32(1)),
                ("recipientKeyIndex", Value::U32(2)),
            ],
        );
        assert_eq!(
            ContactRequestKind::of(&classical),
            ContactRequestKind::Classical
        );
        assert_eq!(
            contact_request_key_exchange_id(&classical),
            Err(ContactRequestKeyExchangeError::Classical)
        );
        assert_eq!(
            contact_request_v2_key(&classical, &SHARED_SECRET).map(|_| ()),
            Err(ContactRequestKeyExchangeError::Classical)
        );

        let v2 = request_v2(ALICE, BOB);
        assert_eq!(ContactRequestKind::of(&v2), ContactRequestKind::KeyExchange);
        assert_eq!(
            contact_request_key_exchange_id(&v2),
            Ok(Identifier::new(KEY_EXCHANGE))
        );

        let malformed = request(ALICE, BOB, &[(KEY_EXCHANGE_ID, Value::U32(1))]);
        assert_eq!(
            ContactRequestKind::of(&malformed),
            ContactRequestKind::KeyExchange
        );
        assert!(matches!(
            contact_request_key_exchange_id(&malformed),
            Err(ContactRequestKeyExchangeError::InvalidKeyExchangeId(_))
        ));
    }

    /// DashPay has the type from protocol version 16, and its `contactRequest` never has the
    /// property.
    #[test]
    fn should_tell_whether_a_dashpay_contract_has_requests_that_name_a_key_exchange() {
        assert!(!dashpay_contact_requests_name_a_key_exchange(&dashpay(15)));
        let latest = dashpay(PlatformVersion::latest().protocol_version);
        assert!(dashpay_contact_requests_name_a_key_exchange(&latest));
        assert!(!names_a_key_exchange(
            latest
                .document_type_for_name(CONTACT_REQUEST)
                .expect("contactRequest")
        ));
        assert!(names_a_key_exchange(
            latest
                .document_type_for_name(CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
                .expect("contactRequestV2")
        ));
    }

    /// Each kind names its document type, and both are types of the latest DashPay.
    #[test]
    fn should_name_the_document_type_of_each_kind() {
        let latest = dashpay(PlatformVersion::latest().protocol_version);
        assert_eq!(
            ContactRequestKind::Classical.document_type_name(),
            "contactRequest"
        );
        assert_eq!(
            ContactRequestKind::KeyExchange.document_type_name(),
            "contactRequestV2"
        );
        for kind in [
            ContactRequestKind::Classical,
            ContactRequestKind::KeyExchange,
        ] {
            assert!(latest
                .document_type_for_name(kind.document_type_name())
                .is_ok());
        }
    }

    /// The id the request key is made with is the DashPay contract's.
    #[test]
    fn should_key_requests_with_the_dashpay_contract_id() {
        assert_eq!(dashpay_contract_id(), SystemDataContract::Dashpay.id());
    }
}
