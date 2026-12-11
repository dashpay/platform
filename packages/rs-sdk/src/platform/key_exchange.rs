//! The key exchange system contract (protocol version 16): one secret shared by two
//! identities, which any contract's documents between the two can be keyed with.
//!
//! A `keyExchange` document is written by one identity to another. Its writer encapsulates to
//! the other party's `ML_KEM_768_ECDH_P384` identity key, the composite of ML-KEM-768 and ECDH
//! on P-384, and the document carries
//!
//! * `toUserId` and `recipientKeyIndex`, the other party and its key,
//! * `kemCiphertext`, the 1,137-byte ciphertext of the encapsulation, which the other party
//!   decapsulates to the secret, and
//! * `senderRecovery`, the secret encrypted to the writer, 60 bytes, because a key
//!   encapsulation leaves its writer nothing to compute the secret from again.
//!
//! The document says nothing about what the secret is for. A document of another contract
//! names the exchange by its id and is keyed by [`key_exchange_use_key`], a key of that one
//! use: the contract, the document type and the writer all enter it. So one exchange serves
//! both directions between the two identities and any number of applications. DashPay's
//! contact request is the first (`contactRequestV2`, see
//! [`dashpay`](crate::platform::dashpay)).
//!
//! * [`Sdk::send_key_exchange`] and [`Sdk::sign_key_exchange`] write one.
//! * [`Sdk::fetch_key_exchange`] reads one by id, and [`Sdk::fetch_key_exchanges_between`]
//!   those two identities wrote to each other.
//! * [`KeyExchange::shared_secret_for_recipient`] and
//!   [`KeyExchange::shared_secret_for_writer`] give each party the secret.
//!
//! Consensus checks that `recipientKeyIndex` names a decryption key of the other party bound
//! to this document type. It does not check the key's type: [`key_exchange_recipient_key_in`]
//! does, for the writer, and a document is immutable, so nothing repairs one written to a key
//! of another type.
//!
//! The formulas are in `platform_encryption` (its `key_exchange` module). The key encapsulation
//! is a standard one; the use key and the recovery field around it are new compositions that
//! have not been reviewed by a cryptographer.

use crate::platform::encrypted_for::{key_requirements_naming, why_unfit};
use crate::platform::transition::broadcast::{wait_after_broadcast, BroadcastStateTransition};
use crate::platform::transition::put_document::prepare_document_state_transition;
use crate::platform::transition::waitable::{single_document_id, Waitable};
use crate::platform::{DataContract, Document, DocumentQuery, Fetch, FetchMany};
use crate::{Error, Sdk};
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{CryptoRng, Rng, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{DocumentTypeRef, IdentityKeyReferenceRequirements};
use dpp::document::{DocumentV0, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType};
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::{platform_value, Bytes32, Value};
use dpp::prelude::{Identifier, TimestampMillis};
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange::{
    self, indexes, properties,
};
use dpp::system_data_contracts::{
    key_exchange_contract, load_system_data_contract, SystemDataContract,
};
use dpp::util::ml_kem_768_ecdh_p384::{self, MlKem768EcdhP384Error};
use dpp::version::feature_initial_protocol_versions::KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;
use drive::query::{OrderClause, WhereClause, WhereOperator};
use platform_encryption::{
    key_exchange_sender_recovery_key, open_key_exchange_sender_recovery,
    seal_key_exchange_sender_recovery, CryptoError, KEY_EXCHANGE_KEM_CIPHERTEXT_LEN,
    KEY_EXCHANGE_SENDER_RECOVERY_LEN, KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN,
    KEY_EXCHANGE_SHARED_SECRET_LEN,
};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};
use zeroize::Zeroizing;

/// The document type of a key exchange, in the key exchange contract.
pub const KEY_EXCHANGE_DOCUMENT_TYPE_NAME: &str = key_exchange::NAME;

/// How many key exchanges of one writer to one other party a read returns: the newest ones.
/// 100 is the platform document-query maximum.
const KEY_EXCHANGES_PAGE_SIZE: u32 = 100;

// `platform_encryption` fixes the sizes of the two properties it builds on; they are the sizes
// of the encapsulation dpp runs and of the properties the contract stores.
const _: () = assert!(KEY_EXCHANGE_KEM_CIPHERTEXT_LEN == ml_kem_768_ecdh_p384::CIPHERTEXT_SIZE);
const _: () = assert!(KEY_EXCHANGE_SHARED_SECRET_LEN == ml_kem_768_ecdh_p384::SHARED_SECRET_SIZE);
const _: () = assert!(KEY_EXCHANGE_KEM_CIPHERTEXT_LEN == key_exchange::KEM_CIPHERTEXT_LENGTH);
const _: () = assert!(KEY_EXCHANGE_SENDER_RECOVERY_LEN == key_exchange::SENDER_RECOVERY_LENGTH);

/// What the writer's wallet gives to seal the `senderRecovery` of a key exchange, and to open
/// it again.
///
/// Both variants hold 32 bytes that are wiped when dropped.
#[derive(Clone)]
pub enum SenderRecovery {
    /// The wallet's sender recovery secret: 32 bytes derived from the seed by hardened
    /// derivation, never from a key whose public half is published. The SDK derives the
    /// recovery key of the exchange's writer and other party from it. It opens every exchange
    /// the wallet wrote, so it is as sensitive as the seed.
    Secret(Zeroizing<[u8; 32]>),
    /// The recovery key of this exchange's writer and other party, which the wallet derived
    /// from its sender recovery secret itself
    /// (`platform_encryption::key_exchange_sender_recovery_key`). For a wallet that keeps the
    /// secret away from the SDK: this key opens the exchanges of one pair only.
    Key(Zeroizing<[u8; 32]>),
}

impl SenderRecovery {
    /// The key that seals and opens the `senderRecovery` of the exchanges `owner_id` writes
    /// to `to_user_id`.
    fn key(&self, owner_id: &Identifier, to_user_id: &Identifier) -> Zeroizing<[u8; 32]> {
        match self {
            SenderRecovery::Secret(secret) => Zeroizing::new(key_exchange_sender_recovery_key(
                secret,
                owner_id.as_bytes(),
                to_user_id.as_bytes(),
            )),
            SenderRecovery::Key(key) => key.clone(),
        }
    }
}

/// Names the variant and never the bytes: they open the exchanges the wallet wrote.
impl fmt::Debug for SenderRecovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SenderRecovery::Secret(_) => "SenderRecovery::Secret(..)",
            SenderRecovery::Key(_) => "SenderRecovery::Key(..)",
        })
    }
}

/// Why a key exchange document could not be read, or its secret not be had.
#[derive(Debug, thiserror::Error)]
pub enum KeyExchangeError {
    /// The document does not carry a property a key exchange has.
    #[error("the key exchange has no {0} property")]
    MissingProperty(&'static str),
    /// A property of the document holds a value of the wrong kind or size.
    #[error("property {property} of the key exchange is malformed: {reason}")]
    InvalidProperty {
        /// The property.
        property: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// `kemCiphertext` is not a ciphertext of the key encapsulation, or the private key given is
    /// not a private key of it.
    #[error("kemCiphertext cannot be decapsulated: {0}")]
    KeyEncapsulation(#[from] MlKem768EcdhP384Error),
    /// `senderRecovery` does not open: it was sealed with another wallet's secret or for
    /// another party, or it or the `kemCiphertext` beside it was altered.
    #[error("senderRecovery cannot be opened: {0}")]
    SenderRecovery(#[source] CryptoError),
}

impl From<KeyExchangeError> for Error {
    fn from(error: KeyExchangeError) -> Self {
        Error::Generic(error.to_string())
    }
}

/// A stored key exchange: a `keyExchange` document, read.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyExchange {
    /// The id of the document, which a document keyed by this exchange names.
    pub id: Identifier,
    /// The writer, who encapsulated.
    pub owner_id: Identifier,
    /// The other party, whose key was encapsulated to.
    pub to_user_id: Identifier,
    /// The id of the other party's key the ciphertext is for.
    pub recipient_key_index: KeyID,
    /// The ciphertext of the encapsulation.
    pub kem_ciphertext: Box<[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN]>,
    /// The secret, encrypted to the writer.
    pub sender_recovery: [u8; KEY_EXCHANGE_SENDER_RECOVERY_LEN],
    /// When the document was stored. A document read from the network has it.
    pub created_at: Option<TimestampMillis>,
}

/// Shows who exchanged and when, not the two byte fields.
impl fmt::Debug for KeyExchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyExchange")
            .field("id", &self.id)
            .field("owner_id", &self.owner_id)
            .field("to_user_id", &self.to_user_id)
            .field("recipient_key_index", &self.recipient_key_index)
            .field("created_at", &self.created_at)
            .finish_non_exhaustive()
    }
}

/// The bytes of the property `name` of a key exchange document, which must be `N` of them.
fn bytes_of<const N: usize>(
    document_properties: &BTreeMap<String, Value>,
    name: &'static str,
) -> Result<[u8; N], KeyExchangeError> {
    let bytes = document_properties
        .get(name)
        .ok_or(KeyExchangeError::MissingProperty(name))?
        .to_binary_bytes()
        .map_err(|e| KeyExchangeError::InvalidProperty {
            property: name,
            reason: e.to_string(),
        })?;
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| KeyExchangeError::InvalidProperty {
            property: name,
            reason: format!("{} bytes where a key exchange has {N}", bytes.len()),
        })
}

impl KeyExchange {
    /// Reads a `keyExchange` document.
    pub fn from_document(document: &Document) -> Result<Self, KeyExchangeError> {
        let document_properties = document.properties();
        let to_user_id = document_properties
            .get(properties::TO_USER_ID)
            .ok_or(KeyExchangeError::MissingProperty(properties::TO_USER_ID))?
            .to_identifier()
            .map_err(|e| KeyExchangeError::InvalidProperty {
                property: properties::TO_USER_ID,
                reason: e.to_string(),
            })?;
        let recipient_key_index = document_properties
            .get(properties::RECIPIENT_KEY_INDEX)
            .ok_or(KeyExchangeError::MissingProperty(
                properties::RECIPIENT_KEY_INDEX,
            ))?
            .to_integer::<KeyID>()
            .map_err(|e| KeyExchangeError::InvalidProperty {
                property: properties::RECIPIENT_KEY_INDEX,
                reason: e.to_string(),
            })?;
        Ok(Self {
            id: document.id(),
            owner_id: document.owner_id(),
            to_user_id,
            recipient_key_index,
            kem_ciphertext: Box::new(bytes_of(document_properties, properties::KEM_CIPHERTEXT)?),
            sender_recovery: bytes_of(document_properties, properties::SENDER_RECOVERY)?,
            created_at: document.created_at(),
        })
    }

    /// Whether the exchange is between `one` and `other`, whichever of the two wrote it.
    pub fn is_between(&self, one: &Identifier, other: &Identifier) -> bool {
        (self.owner_id == *one && self.to_user_id == *other)
            || (self.owner_id == *other && self.to_user_id == *one)
    }

    /// Whether a new document may be keyed by this exchange: `to_identity`, the other party
    /// as it is now, still holds the key the exchange was written to as one an exchange of
    /// `key_exchange_document_type` can be written to ([`key_exchange_recipient_key_in`]).
    /// Whoever wrote the exchange, this is asked of its recipient's key.
    ///
    /// Consensus checks only that a document names an exchange between its two identities,
    /// not that the key is still enabled. An identity disables a key it fears is exposed;
    /// whoever holds that private key opens every exchange written to it. The documents
    /// already keyed by such an exchange stay readable. A new one names another exchange,
    /// or a new one.
    pub fn is_usable_for_new_documents_in(
        &self,
        key_exchange_document_type: DocumentTypeRef,
        to_identity: &Identity,
    ) -> bool {
        to_identity.id() == self.to_user_id
            && key_exchange_recipient_key_in(
                key_exchange_document_type,
                to_identity,
                self.recipient_key_index,
            )
            .is_ok()
    }

    /// [`Self::is_usable_for_new_documents_in`] against the `keyExchange` type of the key
    /// exchange contract this SDK bundles, at the newest protocol version it knows: for a
    /// caller without the contract at hand.
    pub fn is_usable_for_new_documents(&self, to_identity: &Identity) -> bool {
        to_identity.id() == self.to_user_id
            && key_exchange_recipient_key(to_identity, self.recipient_key_index).is_ok()
    }

    /// The secret of the exchange, for the other party (`to_user_id`).
    ///
    /// `recipient_private_key` is the private key of the party's `ML_KEM_768_ECDH_P384` key
    /// `recipient_key_index` names: the 64-byte ML-KEM seed, then the 48-byte P-384 scalar. A
    /// party whose key stays in a signer has the signer decapsulate `kem_ciphertext` instead.
    ///
    /// A ciphertext made for another key decapsulates too, to a secret that is nobody's, so
    /// the wrong private key gives a secret and no error. It shows when what the secret keys
    /// fails to decrypt.
    pub fn shared_secret_for_recipient(
        &self,
        recipient_private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
    ) -> Result<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>, KeyExchangeError> {
        Ok(ml_kem_768_ecdh_p384::decapsulate(
            self.kem_ciphertext.as_slice(),
            recipient_private_key,
        )?)
    }

    /// The secret of the exchange, for its writer (`owner_id`): `sender_recovery` opens the
    /// document's `senderRecovery`. A wallet restored from its seed has the secret of every
    /// exchange it wrote this way.
    ///
    /// The field is authenticated, so another wallet's secret, the key of another pair and
    /// an altered document are refused ([`KeyExchangeError::SenderRecovery`]) and never give
    /// a wrong secret.
    pub fn shared_secret_for_writer(
        &self,
        sender_recovery: &SenderRecovery,
    ) -> Result<Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>, KeyExchangeError> {
        let recovery_key = sender_recovery.key(&self.owner_id, &self.to_user_id);
        open_key_exchange_sender_recovery(
            &recovery_key,
            &self.sender_recovery,
            &self.kem_ciphertext,
        )
        .map(Zeroizing::new)
        .map_err(KeyExchangeError::SenderRecovery)
    }
}

/// The key of one use of a key exchange: of the documents of `document_type_name` in the
/// contract `contract_id` that `writer_id`, one of the two parties, writes naming the exchange
/// `key_exchange_id`, whose secret is `shared_secret`.
///
/// The two parties compute the same key, and no other use of the exchange has it: not the
/// documents the other party writes, nor those of another type or contract.
pub fn key_exchange_use_key(
    shared_secret: &[u8; KEY_EXCHANGE_SHARED_SECRET_LEN],
    key_exchange_id: &Identifier,
    contract_id: &Identifier,
    document_type_name: &str,
    writer_id: &Identifier,
) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(platform_encryption::key_exchange_use_key(
        shared_secret,
        key_exchange_id.as_bytes(),
        contract_id.as_bytes(),
        document_type_name,
        writer_id.as_bytes(),
    ))
}

/// The key of `recipient` a key exchange of `key_exchange_document_type` is written to: its
/// key `key_id`, an enabled `ML_KEM_768_ECDH_P384` key that meets the `keyRequirements` that
/// document type declares on `recipientKeyIndex` (in the key exchange contract, a decryption
/// key bound to `keyExchange`). The declaration is the one of the type the exchange is built
/// from, so the key chosen and the document written are held to the same one.
///
/// This is what the SDK is willing to write. Consensus refuses an exchange to a disabled key,
/// or to one that does not meet the requirements, after the fee is charged, and takes one to
/// a key of another type, which nothing can then read: a document is immutable. A type that
/// declares no requirements on `recipientKeyIndex` takes no key.
pub fn key_exchange_recipient_key_in<'a>(
    key_exchange_document_type: DocumentTypeRef,
    recipient: &'a Identity,
    key_id: KeyID,
) -> Result<&'a IdentityPublicKey, Error> {
    recipient_key_under(
        key_rule_of(key_exchange_document_type).as_ref(),
        recipient,
        key_id,
    )
}

/// [`key_exchange_recipient_key_in`] against the `keyExchange` type of the key exchange
/// contract this SDK bundles, at the newest protocol version it knows: for a caller without
/// the contract at hand, such as one choosing a key before it writes. The exchange itself is
/// built, and its key checked again, against the type it is written as ([`new_key_exchange`]).
pub fn key_exchange_recipient_key(
    recipient: &Identity,
    key_id: KeyID,
) -> Result<&IdentityPublicKey, Error> {
    recipient_key_under(bundled_key_exchange_key_rule(), recipient, key_id)
}

/// The keys of `identity` an exchange of `key_exchange_document_type` can be written to
/// ([`key_exchange_recipient_key_in`]), lowest key id first. An identity without one cannot be
/// reached.
pub fn key_exchange_recipient_keys_in<'a>(
    key_exchange_document_type: DocumentTypeRef,
    identity: &'a Identity,
) -> impl Iterator<Item = &'a IdentityPublicKey> + 'a {
    let rule = key_rule_of(key_exchange_document_type);
    identity
        .public_keys()
        .values()
        .filter(move |key| why_not_key_exchange_key(key, rule.as_ref()).is_none())
}

/// [`key_exchange_recipient_keys_in`] against the `keyExchange` type of the key exchange
/// contract this SDK bundles, at the newest protocol version it knows
/// ([`key_exchange_recipient_key`]).
pub fn key_exchange_recipient_keys(
    identity: &Identity,
) -> impl Iterator<Item = &IdentityPublicKey> + '_ {
    identity
        .public_keys()
        .values()
        .filter(|key| why_not_key_exchange_key(key, bundled_key_exchange_key_rule()).is_none())
}

/// The key `key_id` of `recipient` if an exchange can be written to it under `rule`, the
/// refusal otherwise.
fn recipient_key_under<'a>(
    rule: Option<&KeyExchangeKeyRule>,
    recipient: &'a Identity,
    key_id: KeyID,
) -> Result<&'a IdentityPublicKey, Error> {
    let key = recipient.public_keys().get(&key_id).ok_or_else(|| {
        Error::Generic(format!(
            "the identity {} has no key {key_id}",
            recipient.id()
        ))
    })?;
    match why_not_key_exchange_key(key, rule) {
        None => Ok(key),
        Some(refusal) => Err(Error::Generic(format!(
            "a key exchange is written to an enabled ML_KEM_768_ECDH_P384 decryption key bound \
             to the {KEY_EXCHANGE_DOCUMENT_TYPE_NAME} document type, and key {key_id} of {} \
             {refusal}",
            recipient.id()
        ))),
    }
}

/// What a key exchange document type declares of the key its `recipientKeyIndex` names: the
/// `keyRequirements` of that reference, and the contract and document type that declare them,
/// which a `boundTo` requirement is read against.
struct KeyExchangeKeyRule {
    requirements: Vec<IdentityKeyReferenceRequirements>,
    contract_id: Identifier,
    document_type_name: String,
}

/// Why `key` cannot be the key a key exchange is written to under `rule`, `None` when it can.
///
/// Its type is the SDK's own requirement: consensus does not hold the key to one, and the
/// SDK encapsulates to this one. The rest is what consensus checks, with the same predicate
/// over the declaration ([`IdentityKeyReferenceRequirements`]), read against the contract that
/// declares it: not disabled, and meeting the requirements. No rule (`None`) takes no key,
/// rather than any.
fn why_not_key_exchange_key(
    key: &IdentityPublicKey,
    rule: Option<&KeyExchangeKeyRule>,
) -> Option<String> {
    if key.key_type() != KeyType::ML_KEM_768_ECDH_P384 {
        return Some(format!("is an {} key", key.key_type()));
    }
    let Some(rule) = rule else {
        return Some(
            "cannot be checked: the key exchange document type declares no keyRequirements on \
             recipientKeyIndex"
                .to_string(),
        );
    };
    why_unfit(
        key,
        &rule.requirements,
        &[],
        rule.contract_id,
        &rule.document_type_name,
    )
}

/// The [`KeyExchangeKeyRule`] `key_exchange_document_type` declares, with its own contract
/// and name, `None` when it declares no requirements on `recipientKeyIndex`.
fn key_rule_of(key_exchange_document_type: DocumentTypeRef) -> Option<KeyExchangeKeyRule> {
    let requirements =
        key_requirements_naming(key_exchange_document_type, properties::RECIPIENT_KEY_INDEX);
    (!requirements.is_empty()).then(|| KeyExchangeKeyRule {
        requirements,
        contract_id: key_exchange_document_type.data_contract_id(),
        document_type_name: key_exchange_document_type.name().to_string(),
    })
}

/// [`key_rule_of`] the `keyExchange` type of the key exchange contract this SDK bundles at the
/// newest protocol version it knows, read once. `None` when it declares none or cannot be
/// read.
fn bundled_key_exchange_key_rule() -> Option<&'static KeyExchangeKeyRule> {
    static RULE: OnceLock<Option<KeyExchangeKeyRule>> = OnceLock::new();
    RULE.get_or_init(|| {
        let contract =
            load_system_data_contract(SystemDataContract::KeyExchange, PlatformVersion::latest())
                .ok()?;
        key_rule_of(
            contract
                .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
                .ok()?,
        )
    })
    .as_ref()
}

/// A key exchange document that is not stored yet, and its secret.
pub struct NewKeyExchange {
    /// The document. From protocol version 14 the id of a new document also commits to the
    /// identity contract nonce of its create transition, so this id is a placeholder: the id
    /// of the exchange is the one [`Sdk::sign_key_exchange`] returns.
    pub document: Document,
    /// The entropy the document's id is derived from, which its create transition carries.
    pub entropy: Bytes32,
    /// The secret the exchange establishes.
    pub shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

/// Encapsulates to the key `recipient_key_id` of `recipient` and seals the secret for the
/// writer: the key exchange document `owner_id` writes to `recipient`.
///
/// The key must be one [`key_exchange_recipient_key_in`] gives for
/// `key_exchange_document_type`, which it is checked against. The randomness of the
/// encapsulation, the nonce of the recovery field and the document's entropy are drawn from
/// `rng`, fresh on every call, a retry included. They decide the secret, so `rng` must be a
/// cryptographic generator seeded from the operating system (as [`Sdk::sign_key_exchange`]
/// seeds one); a seeded one is for tests.
pub fn new_key_exchange(
    key_exchange_document_type: DocumentTypeRef,
    owner_id: Identifier,
    recipient: &Identity,
    recipient_key_id: KeyID,
    sender_recovery: &SenderRecovery,
    rng: &mut impl CryptoRng,
) -> Result<NewKeyExchange, Error> {
    let to_user_id = recipient.id();
    if to_user_id == owner_id {
        return Err(Error::InvalidRequest(
            "a key exchange is between two identities: its writer cannot be the other party"
                .to_string(),
        ));
    }
    let recipient_key =
        key_exchange_recipient_key_in(key_exchange_document_type, recipient, recipient_key_id)?;

    let mut randomness = Zeroizing::new([0u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE]);
    rng.fill_bytes(randomness.as_mut_slice());
    let (kem_ciphertext, shared_secret) = ml_kem_768_ecdh_p384::encapsulate_deterministic(
        recipient_key.data().as_slice(),
        &randomness,
    )
    .map_err(|e| {
        Error::Generic(format!(
            "key {recipient_key_id} of {to_user_id} cannot be encapsulated to: {e}"
        ))
    })?;
    let ciphertext: &[u8; KEY_EXCHANGE_KEM_CIPHERTEXT_LEN] =
        kem_ciphertext.as_slice().try_into().map_err(|_| {
            Error::Generic(format!(
                "the key encapsulation gave a ciphertext of {} bytes",
                kem_ciphertext.len()
            ))
        })?;

    let mut nonce = [0u8; KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN];
    rng.fill_bytes(&mut nonce);
    let sealed = seal_key_exchange_sender_recovery(
        &sender_recovery.key(&owner_id, &to_user_id),
        &nonce,
        ciphertext,
        &shared_secret,
    );

    let entropy = Bytes32::new(rng.random());
    let id = Document::generate_document_id_v0(
        &key_exchange_document_type.data_contract_id(),
        &owner_id,
        key_exchange_document_type.name(),
        entropy.as_slice(),
    );
    let document_properties = BTreeMap::from([
        (
            properties::TO_USER_ID.to_string(),
            Value::Identifier(to_user_id.to_buffer()),
        ),
        (
            properties::RECIPIENT_KEY_INDEX.to_string(),
            Value::U32(recipient_key_id),
        ),
        (
            properties::KEM_CIPHERTEXT.to_string(),
            Value::Bytes(kem_ciphertext),
        ),
        (
            properties::SENDER_RECOVERY.to_string(),
            Value::Bytes(sealed.to_vec()),
        ),
    ]);
    let document = Document::V0(DocumentV0 {
        contract_version: None,
        id,
        owner_id,
        properties: document_properties,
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
    });
    Ok(NewKeyExchange {
        document,
        entropy,
        shared_secret,
    })
}

/// What a key exchange is written from.
pub struct KeyExchangeInput<S: Signer<IdentityPublicKey>> {
    /// The writer.
    pub owner_id: Identifier,
    /// The other party, with its keys.
    pub recipient: Identity,
    /// The id of the other party's key to encapsulate to, one
    /// [`key_exchange_recipient_keys`] gives.
    pub recipient_key_id: KeyID,
    /// What seals the document's `senderRecovery`, so the writer has the secret again from
    /// its seed.
    pub sender_recovery: SenderRecovery,
    /// The writer's key that signs the document's create transition.
    pub identity_public_key: IdentityPublicKey,
    /// The signer of that key.
    pub signer: S,
}

/// A key exchange signed and not yet broadcast ([`Sdk::sign_key_exchange`]).
pub struct SignedKeyExchange {
    /// The signed `keyExchange` create transition. Broadcasting these same bytes again is a
    /// retry of this exchange, never a second one: the transition carries its identity
    /// contract nonce.
    pub state_transition: StateTransition,
    /// The id the exchange document has once stored, which a document keyed by it names.
    pub key_exchange_id: Identifier,
    /// The secret the exchange establishes.
    pub shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

/// A key exchange that was stored ([`Sdk::send_key_exchange`]).
pub struct SentKeyExchange {
    /// The exchange, as the network holds it.
    pub key_exchange: KeyExchange,
    /// The secret the exchange establishes.
    pub shared_secret: Zeroizing<[u8; KEY_EXCHANGE_SHARED_SECRET_LEN]>,
}

impl Sdk {
    /// The key exchange system contract: from the context provider when it holds it, fetched
    /// otherwise.
    ///
    /// The contract exists from protocol version 16. An SDK that runs an earlier version
    /// first learns the network's; a network still below 16 has no such contract, which is an
    /// error.
    pub async fn fetch_key_exchange_contract(&self) -> Result<Arc<DataContract>, Error> {
        self.require_protocol_version(
            KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION,
            "the key exchange contract",
        )
        .await?;
        self.fetch_system_data_contract(key_exchange_contract::ID)
            .await?
            .ok_or_else(|| {
                Error::MissingDependency(
                    "key exchange contract".to_string(),
                    key_exchange_contract::ID.to_string(Encoding::Base58),
                )
            })
    }

    /// Sign a key exchange without broadcasting it: what [`Sdk::send_key_exchange`] submits,
    /// for a caller that keeps the signed transition so that a retry broadcasts the same
    /// bytes again and does not write a second exchange.
    ///
    /// The transition takes the writer's next identity contract nonce for the key exchange
    /// contract. Every call encapsulates anew, so two calls give two exchanges with two
    /// secrets.
    pub async fn sign_key_exchange<S: Signer<IdentityPublicKey>>(
        &self,
        input: KeyExchangeInput<S>,
    ) -> Result<SignedKeyExchange, Error> {
        let contract = self.fetch_key_exchange_contract().await?;
        self.sign_key_exchange_against(&contract, input).await
    }

    /// [`Sdk::sign_key_exchange`] against `contract`, the key exchange contract the caller
    /// resolved: the document is built as its `keyExchange` type, and the recipient's key
    /// checked against that type's declaration.
    async fn sign_key_exchange_against<S: Signer<IdentityPublicKey>>(
        &self,
        contract: &DataContract,
        input: KeyExchangeInput<S>,
    ) -> Result<SignedKeyExchange, Error> {
        let document_type = contract
            .document_type_cloned_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .map_err(|_| {
                Error::Generic(format!(
                    "the key exchange contract has no {KEY_EXCHANGE_DOCUMENT_TYPE_NAME} \
                     document type"
                ))
            })?;
        let NewKeyExchange {
            document,
            entropy,
            shared_secret,
        } = new_key_exchange(
            document_type.as_ref(),
            input.owner_id,
            &input.recipient,
            input.recipient_key_id,
            &input.sender_recovery,
            &mut StdRng::from_os_rng(),
        )?;
        let state_transition = prepare_document_state_transition(
            &document,
            self,
            document_type,
            Some(entropy.0),
            input.identity_public_key,
            None, // token payment info
            &input.signer,
            None, // settings
        )
        .await?;
        let key_exchange_id = single_document_id(&state_transition)?;
        Ok(SignedKeyExchange {
            state_transition,
            key_exchange_id,
            shared_secret,
        })
    }

    /// Write a key exchange from `input.owner_id` to `input.recipient` and wait until it is
    /// stored: the exchange as the network holds it, and its secret.
    ///
    /// A document keyed by the exchange names it by id and is refused until the exchange is
    /// stored, and one state transition carries one document, so the exchange is written
    /// first and the document after it.
    ///
    /// The exchange is built against the contract this SDK's context provider resolves
    /// ([`Sdk::require_confirmable_document_type`]), the one the proof that confirms it is
    /// verified with, resolved once. If the provider cannot resolve the `keyExchange` type,
    /// the call is refused before anything is signed, or a nonce taken: the exchange would be
    /// stored and paid for, and the call could give neither its id nor its secret, so that
    /// calling again would write a second one.
    pub async fn send_key_exchange<S: Signer<IdentityPublicKey>>(
        &self,
        input: KeyExchangeInput<S>,
    ) -> Result<SentKeyExchange, Error> {
        self.require_protocol_version(
            KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION,
            "the key exchange contract",
        )
        .await?;
        let contract = self
            .require_confirmable_document_type(
                key_exchange_contract::ID,
                KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
            )
            .await?;
        let SignedKeyExchange {
            state_transition,
            shared_secret,
            ..
        } = self.sign_key_exchange_against(&contract, input).await?;
        let broadcast = state_transition.broadcast(self, None).await;
        let document = wait_after_broadcast(
            broadcast,
            <Document as Waitable>::wait_for_response(self, state_transition, None),
        )
        .await?;
        Ok(SentKeyExchange {
            key_exchange: KeyExchange::from_document(&document)?,
            shared_secret,
        })
    }

    /// The key exchange with id `key_exchange_id`, `None` when there is none.
    pub async fn fetch_key_exchange(
        &self,
        key_exchange_id: Identifier,
    ) -> Result<Option<KeyExchange>, Error> {
        let contract = self.fetch_key_exchange_contract().await?;
        let query = key_exchange_query(contract, key_exchange_id)?;
        Ok(Document::fetch(self, query)
            .await?
            .map(|document| KeyExchange::from_document(&document))
            .transpose()?)
    }

    /// The key exchanges `owner_id` wrote to `to_user_id`, newest first, at most the 100
    /// newest.
    ///
    /// A document that does not read as a key exchange is left out: consensus stores none.
    pub async fn fetch_key_exchanges_from_to(
        &self,
        owner_id: Identifier,
        to_user_id: Identifier,
    ) -> Result<Vec<KeyExchange>, Error> {
        let contract = self.fetch_key_exchange_contract().await?;
        let query = key_exchanges_from_to_query(contract, owner_id, to_user_id)?;
        let documents = Document::fetch_many(self, query).await?;
        Ok(documents
            .into_iter()
            .filter_map(|(_, document)| document)
            .filter_map(|document| KeyExchange::from_document(&document).ok())
            .collect())
    }

    /// The key exchanges between `one` and `other`, whichever of the two wrote them, newest
    /// first: at most the 100 newest of each writer.
    ///
    /// Either party reads the secret of any of them, so an identity that is about to write a
    /// document to the other first looks here for an exchange to name, and writes one only
    /// when there is none it can open.
    pub async fn fetch_key_exchanges_between(
        &self,
        one: Identifier,
        other: Identifier,
    ) -> Result<Vec<KeyExchange>, Error> {
        let mut key_exchanges = self.fetch_key_exchanges_from_to(one, other).await?;
        key_exchanges.extend(self.fetch_key_exchanges_from_to(other, one).await?);
        // Newest first; the id settles two of one block, so the order does not depend on
        // which of the two reads came first.
        key_exchanges.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(key_exchanges)
    }
}

/// The query for the key exchange with id `key_exchange_id`, which
/// [`Sdk::fetch_key_exchange`] makes. `contract` is the key exchange contract.
pub fn key_exchange_query(
    contract: Arc<DataContract>,
    key_exchange_id: Identifier,
) -> Result<DocumentQuery, Error> {
    Ok(
        DocumentQuery::new(contract, KEY_EXCHANGE_DOCUMENT_TYPE_NAME)?
            .with_document_id(&key_exchange_id),
    )
}

/// The query for the key exchanges `owner_id` wrote to `to_user_id`, newest first, through
/// the index over the writer, the other party and the time, which
/// [`Sdk::fetch_key_exchanges_from_to`] makes. `contract` is the key exchange contract.
pub fn key_exchanges_from_to_query(
    contract: Arc<DataContract>,
    owner_id: Identifier,
    to_user_id: Identifier,
) -> Result<DocumentQuery, Error> {
    debug_assert!(contract
        .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
        .is_ok_and(|document_type| document_type.indexes().contains_key(indexes::BY_PAIR)));
    Ok(
        DocumentQuery::new(contract, KEY_EXCHANGE_DOCUMENT_TYPE_NAME)?
            .with_where(WhereClause {
                field: "$ownerId".to_string(),
                operator: WhereOperator::Equal,
                value: platform_value!(owner_id),
            })
            .with_where(WhereClause {
                field: properties::TO_USER_ID.to_string(),
                operator: WhereOperator::Equal,
                value: platform_value!(to_user_id),
            })
            .with_order_by(OrderClause {
                field: "$createdAt".to_string(),
                ascending: false,
            })
            .with_limit(KEY_EXCHANGES_PAGE_SIZE),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::Purpose;
    use dpp::identity::{IdentityV0, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;

    /// The private key of the other party's key in these tests: the ML-KEM seed `09…09`
    /// followed by the P-384 scalar `09…09`.
    const RECIPIENT_PRIVATE_KEY: [u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] =
        [9; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];
    const RECIPIENT_KEY_ID: KeyID = 5;
    const RECOVERY_SECRET: [u8; 32] = [0x42; 32];

    fn contract() -> DataContract {
        load_system_data_contract(SystemDataContract::KeyExchange, PlatformVersion::latest())
            .expect("the key exchange contract loads")
    }

    fn bound_to_key_exchange() -> Option<ContractBounds> {
        Some(ContractBounds::SingleContractDocumentType {
            id: key_exchange_contract::ID,
            document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
        })
    }

    fn key(
        id: KeyID,
        key_type: KeyType,
        purpose: Purpose,
        contract_bounds: Option<ContractBounds>,
        data: Vec<u8>,
    ) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds,
            key_type,
            read_only: false,
            data: BinaryData::new(data),
            disabled_at: None,
        })
    }

    fn encapsulation_key() -> Vec<u8> {
        ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(&RECIPIENT_PRIVATE_KEY)
            .expect("the private key has an encapsulation key")
    }

    fn identity(id: [u8; 32], keys: Vec<IdentityPublicKey>) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::new(id),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision: 0,
        })
    }

    fn recipient() -> Identity {
        identity(
            [2; 32],
            vec![key(
                RECIPIENT_KEY_ID,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                bound_to_key_exchange(),
                encapsulation_key(),
            )],
        )
    }

    fn owner_id() -> Identifier {
        Identifier::new([1; 32])
    }

    fn secret() -> SenderRecovery {
        SenderRecovery::Secret(Zeroizing::new(RECOVERY_SECRET))
    }

    fn built(rng: &mut impl CryptoRng) -> NewKeyExchange {
        let contract = contract();
        new_key_exchange(
            contract
                .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
                .expect("keyExchange"),
            owner_id(),
            &recipient(),
            RECIPIENT_KEY_ID,
            &secret(),
            rng,
        )
        .expect("the exchange is built")
    }

    fn with_property(mut document: Document, name: &str, value: Option<Value>) -> Document {
        let Document::V0(v0) = &mut document;
        match value {
            Some(value) => v0.properties.insert(name.to_string(), value),
            None => v0.properties.remove(name),
        };
        document
    }

    /// The document that is built is one the contract takes: every property the type requires
    /// besides the timestamp the network sets, at the sizes it stores, and nothing more.
    #[test]
    fn should_build_a_key_exchange_the_contract_takes() {
        let contract = contract();
        let document_type = contract
            .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .expect("keyExchange");
        let new = built(&mut StdRng::seed_from_u64(1));

        let mut names: Vec<&str> = new
            .document
            .properties()
            .keys()
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        let mut required: Vec<&str> = document_type
            .required_fields()
            .iter()
            .map(String::as_str)
            .filter(|name| !name.starts_with('$'))
            .collect();
        required.sort_unstable();
        assert_eq!(names, required);
        let mut declared: Vec<&str> = document_type
            .properties()
            .keys()
            .map(String::as_str)
            .collect();
        declared.sort_unstable();
        assert_eq!(names, declared);

        let key_exchange = KeyExchange::from_document(&new.document).expect("it reads");
        assert_eq!(key_exchange.owner_id, owner_id());
        assert_eq!(key_exchange.to_user_id, recipient().id());
        assert_eq!(key_exchange.recipient_key_index, RECIPIENT_KEY_ID);
        assert_eq!(key_exchange.created_at, None);
        assert_eq!(
            new.document.id(),
            Document::generate_document_id_v0(
                &key_exchange_contract::ID,
                &owner_id(),
                KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
                new.entropy.as_slice(),
            )
        );
    }

    /// Both parties come to the secret the exchange was built with: the other party by
    /// decapsulating with its private key, the writer by opening the recovery field with its
    /// recovery secret, or with the recovery key of the pair it derived from it.
    #[test]
    fn should_give_the_writer_and_the_other_party_the_secret_of_the_exchange() {
        let new = built(&mut StdRng::seed_from_u64(1));
        let key_exchange = KeyExchange::from_document(&new.document).expect("it reads");

        let for_recipient = key_exchange
            .shared_secret_for_recipient(&RECIPIENT_PRIVATE_KEY)
            .expect("the ciphertext decapsulates");
        assert_eq!(*for_recipient, *new.shared_secret);

        let for_writer = key_exchange
            .shared_secret_for_writer(&secret())
            .expect("the recovery field opens");
        assert_eq!(*for_writer, *new.shared_secret);

        let pair_key = SenderRecovery::Key(Zeroizing::new(key_exchange_sender_recovery_key(
            &RECOVERY_SECRET,
            owner_id().as_bytes(),
            recipient().id().as_bytes(),
        )));
        assert_eq!(
            *key_exchange
                .shared_secret_for_writer(&pair_key)
                .expect("the pair's key opens the field"),
            *new.shared_secret
        );
    }

    /// Every exchange has its own secret, ciphertext, recovery nonce and entropy, also for
    /// the same two identities.
    #[test]
    fn should_encapsulate_anew_for_every_exchange() {
        let mut rng = StdRng::seed_from_u64(1);
        let (first, second) = (built(&mut rng), built(&mut rng));
        assert_ne!(*first.shared_secret, *second.shared_secret);
        assert_ne!(first.entropy, second.entropy);
        let (first, second) = (
            KeyExchange::from_document(&first.document).expect("it reads"),
            KeyExchange::from_document(&second.document).expect("it reads"),
        );
        assert_ne!(first.kem_ciphertext, second.kem_ciphertext);
        assert_ne!(
            first.sender_recovery[..KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN],
            second.sender_recovery[..KEY_EXCHANGE_SENDER_RECOVERY_NONCE_LEN]
        );
    }

    /// The recovery field opens for the wallet that wrote the exchange and for that pair
    /// alone, and not once the document was altered.
    #[test]
    fn should_not_open_the_recovery_field_with_another_secret_or_once_it_was_changed() {
        let new = built(&mut StdRng::seed_from_u64(1));
        let key_exchange = KeyExchange::from_document(&new.document).expect("it reads");

        let another_wallet = SenderRecovery::Secret(Zeroizing::new([0x43; 32]));
        assert!(matches!(
            key_exchange.shared_secret_for_writer(&another_wallet),
            Err(KeyExchangeError::SenderRecovery(_))
        ));

        // The same wallet's key for another party
        let another_pair = SenderRecovery::Key(Zeroizing::new(key_exchange_sender_recovery_key(
            &RECOVERY_SECRET,
            owner_id().as_bytes(),
            &[3; 32],
        )));
        assert!(matches!(
            key_exchange.shared_secret_for_writer(&another_pair),
            Err(KeyExchangeError::SenderRecovery(_))
        ));

        // The ciphertext is authenticated with the field
        let mut altered = key_exchange.clone();
        altered.kem_ciphertext[0] ^= 1;
        assert!(matches!(
            altered.shared_secret_for_writer(&secret()),
            Err(KeyExchangeError::SenderRecovery(_))
        ));

        // And so are the two identities, through the recovery key
        let mut moved = key_exchange.clone();
        moved.to_user_id = Identifier::new([3; 32]);
        assert!(matches!(
            moved.shared_secret_for_writer(&secret()),
            Err(KeyExchangeError::SenderRecovery(_))
        ));

        // Another private key decapsulates to a secret that is nobody's, with no error
        let other_private_key = [8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];
        let nobodys = key_exchange
            .shared_secret_for_recipient(&other_private_key)
            .expect("any private key decapsulates");
        assert_ne!(*nobodys, *new.shared_secret);
    }

    /// A use key belongs to one exchange, one contract, one document type and one writer.
    #[test]
    fn should_give_every_use_of_an_exchange_its_own_key() {
        let shared_secret = [5u8; 32];
        let (exchange, contract_id) = (Identifier::new([6; 32]), Identifier::new([7; 32]));
        let (alice, bob) = (Identifier::new([1; 32]), Identifier::new([2; 32]));
        let key = key_exchange_use_key(&shared_secret, &exchange, &contract_id, "note", &alice);

        assert_eq!(
            *key,
            *key_exchange_use_key(&shared_secret, &exchange, &contract_id, "note", &alice)
        );
        for other in [
            key_exchange_use_key(&[4u8; 32], &exchange, &contract_id, "note", &alice),
            key_exchange_use_key(&shared_secret, &contract_id, &contract_id, "note", &alice),
            key_exchange_use_key(&shared_secret, &exchange, &exchange, "note", &alice),
            key_exchange_use_key(&shared_secret, &exchange, &contract_id, "notes", &alice),
            key_exchange_use_key(&shared_secret, &exchange, &contract_id, "note", &bob),
        ] {
            assert_ne!(*key, *other);
        }
    }

    /// The SDK writes an exchange only to a key the other party can open it with and
    /// consensus takes: an enabled `ML_KEM_768_ECDH_P384` decryption key bound to the
    /// `keyExchange` type. And never to the writer itself.
    #[test]
    fn should_refuse_a_key_exchange_to_a_key_that_is_not_for_one() {
        let contract = contract();
        let document_type = contract
            .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .expect("keyExchange");
        let build = |recipient: &Identity, key_id: KeyID| {
            new_key_exchange(
                document_type,
                owner_id(),
                recipient,
                key_id,
                &secret(),
                &mut StdRng::seed_from_u64(1),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        };
        let kem_key = |purpose, contract_bounds| {
            key(
                RECIPIENT_KEY_ID,
                KeyType::ML_KEM_768_ECDH_P384,
                purpose,
                contract_bounds,
                encapsulation_key(),
            )
        };
        let refusal = |key: IdentityPublicKey| {
            build(&identity([2; 32], vec![key]), RECIPIENT_KEY_ID).expect_err("the key is refused")
        };

        assert!(build(&recipient(), RECIPIENT_KEY_ID).is_ok());
        assert!(build(&recipient(), 6)
            .expect_err("no such key")
            .contains("has no key 6"));

        let secp256k1 = key(
            RECIPIENT_KEY_ID,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
            bound_to_key_exchange(),
            vec![2; 33],
        );
        assert!(refusal(secp256k1).contains("is an ECDSA_SECP256K1 key"));
        assert!(
            refusal(kem_key(Purpose::ENCRYPTION, bound_to_key_exchange()))
                .contains("keyRequirements purpose decryption: it has encryption")
        );
        assert!(refusal(kem_key(Purpose::DECRYPTION, None))
            .contains("keyRequirements boundTo keyExchange: it has no contract bounds"));
        let bound_to_another_type = Some(ContractBounds::SingleContractDocumentType {
            id: key_exchange_contract::ID,
            document_type_name: "other".to_string(),
        });
        assert!(refusal(kem_key(Purpose::DECRYPTION, bound_to_another_type))
            .contains("keyRequirements boundTo keyExchange"));
        let bound_to_the_contract = Some(ContractBounds::SingleContract {
            id: key_exchange_contract::ID,
        });
        assert!(refusal(kem_key(Purpose::DECRYPTION, bound_to_the_contract))
            .contains("keyRequirements boundTo keyExchange"));
        let mut disabled = kem_key(Purpose::DECRYPTION, bound_to_key_exchange());
        let IdentityPublicKey::V0(v0) = &mut disabled else {
            panic!("a v0 key");
        };
        v0.disabled_at = Some(1);
        assert!(refusal(disabled).contains("is disabled"));

        // The keys an identity can be reached with are those and no other
        let mixed = identity(
            [2; 32],
            vec![
                key(
                    1,
                    KeyType::ECDSA_SECP256K1,
                    Purpose::DECRYPTION,
                    None,
                    vec![2; 33],
                ),
                key(
                    3,
                    KeyType::ML_KEM_768_ECDH_P384,
                    Purpose::DECRYPTION,
                    None,
                    encapsulation_key(),
                ),
                key(
                    7,
                    KeyType::ML_KEM_768_ECDH_P384,
                    Purpose::DECRYPTION,
                    bound_to_key_exchange(),
                    encapsulation_key(),
                ),
            ],
        );
        let reachable: Vec<KeyID> = key_exchange_recipient_keys(&mixed)
            .map(|key| key.id())
            .collect();
        assert_eq!(reachable, vec![7]);

        // The writer is not the other party
        let myself = identity(
            owner_id().to_buffer(),
            recipient().public_keys().values().cloned().collect(),
        );
        assert!(build(&myself, RECIPIENT_KEY_ID)
            .expect_err("an exchange with oneself is refused")
            .contains("between two identities"));
    }

    /// The key an exchange is written to is held to the declaration of the document type the
    /// exchange is built as, not to the one this SDK bundles: a type that declares no
    /// `keyRequirements` on `recipientKeyIndex` takes no key, and building an exchange as that
    /// type is refused, though the bundled `keyExchange` takes the key.
    #[test]
    fn should_hold_the_recipient_key_to_the_declaration_of_the_type_written() {
        let contract = contract();
        let key_exchange_type = contract
            .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .expect("keyExchange");
        let dashpay =
            load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
                .expect("the DashPay contract loads");
        let undeclared = dashpay.document_type_for_name("profile").expect("profile");
        let recipient = recipient();

        assert!(
            key_exchange_recipient_key_in(key_exchange_type, &recipient, RECIPIENT_KEY_ID).is_ok()
        );
        assert!(key_exchange_recipient_key(&recipient, RECIPIENT_KEY_ID).is_ok());
        assert_eq!(
            key_exchange_recipient_keys_in(key_exchange_type, &recipient)
                .map(|key| key.id())
                .collect::<Vec<_>>(),
            vec![RECIPIENT_KEY_ID]
        );

        let refusal = key_exchange_recipient_key_in(undeclared, &recipient, RECIPIENT_KEY_ID)
            .expect_err("no declaration, no key");
        assert!(
            refusal.to_string().contains("declares no keyRequirements"),
            "{refusal}"
        );
        assert_eq!(
            key_exchange_recipient_keys_in(undeclared, &recipient).count(),
            0
        );
        let key_exchange =
            KeyExchange::from_document(&built(&mut StdRng::seed_from_u64(1)).document)
                .expect("it reads");
        assert!(key_exchange.is_usable_for_new_documents_in(key_exchange_type, &recipient));
        assert!(!key_exchange.is_usable_for_new_documents_in(undeclared, &recipient));
        assert!(new_key_exchange(
            undeclared,
            owner_id(),
            &recipient,
            RECIPIENT_KEY_ID,
            &secret(),
            &mut StdRng::seed_from_u64(1),
        )
        .is_err());
    }

    /// A provider that serves the key exchange contract and counts how often it is asked.
    #[cfg(feature = "mocks")]
    struct CountingProvider {
        contract: Arc<DataContract>,
        asked: std::sync::atomic::AtomicUsize,
    }

    #[cfg(feature = "mocks")]
    impl dash_context_provider::ContextProvider for CountingProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, dash_context_provider::ContextProviderError>
        {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(Some(Arc::clone(&self.contract)))
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<
            Option<dpp::data_contract::TokenConfiguration>,
            dash_context_provider::ContextProviderError,
        > {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], dash_context_provider::ContextProviderError> {
            Err(dash_context_provider::ContextProviderError::InvalidQuorum(
                "no quorum in this test".to_string(),
            ))
        }

        fn get_platform_activation_height(
            &self,
        ) -> Result<dpp::prelude::CoreBlockHeight, dash_context_provider::ContextProviderError>
        {
            Ok(1)
        }
    }

    /// Sending an exchange resolves the contract once, from the provider the confirmation is
    /// verified with, and signs against that contract: the provider is asked once before
    /// the nonce read, which fails here as no answer is staged.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_resolve_the_key_exchange_contract_once_to_send_an_exchange() {
        use crate::sdk::put_test_support::CountingSigner;
        use std::sync::atomic::Ordering;

        let provider = Arc::new(CountingProvider {
            contract: Arc::new(contract()),
            asked: std::sync::atomic::AtomicUsize::new(0),
        });
        let sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(Arc::clone(&provider))
            .build()
            .expect("a mock sdk");
        let signing_key = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            0,
            Some(1),
            PlatformVersion::latest(),
        )
        .expect("a key")
        .0;
        let signer = Arc::new(CountingSigner::default());

        sdk.send_key_exchange(KeyExchangeInput {
            owner_id: owner_id(),
            recipient: recipient(),
            recipient_key_id: RECIPIENT_KEY_ID,
            sender_recovery: secret(),
            identity_public_key: signing_key,
            signer: Arc::clone(&signer),
        })
        .await
        .err()
        .expect("the nonce read has no answer");

        assert_eq!(provider.asked.load(Ordering::SeqCst), 1);
        assert_eq!(signer.0.load(Ordering::SeqCst), 0, "nothing was signed");
    }

    /// A key exchange type of another contract is read against that contract: a key bound to
    /// its own `keyExchange` type is taken for it, and one bound to the system contract's is
    /// refused for it, as consensus reads the `boundTo` of a reference against the contract
    /// that declares it.
    #[test]
    fn should_check_a_key_against_the_contract_that_declares_the_exchange_type() {
        use dpp::data_contract::accessors::v0::DataContractV0Setters;

        let other_contract_id = Identifier::new([9; 32]);
        let mut other = contract();
        other.set_id(other_contract_id);
        let other_type = other
            .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .expect("keyExchange");
        let bound_to_other = Some(ContractBounds::SingleContractDocumentType {
            id: other_contract_id,
            document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
        });
        let kem_key = |contract_bounds| {
            key(
                RECIPIENT_KEY_ID,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                contract_bounds,
                encapsulation_key(),
            )
        };

        let of_other = identity([2; 32], vec![kem_key(bound_to_other)]);
        assert!(key_exchange_recipient_key_in(other_type, &of_other, RECIPIENT_KEY_ID).is_ok());
        assert_eq!(
            key_exchange_recipient_keys_in(other_type, &of_other).count(),
            1
        );
        assert!(
            key_exchange_recipient_key(&of_other, RECIPIENT_KEY_ID).is_err(),
            "the system contract's type does not take a key bound to another contract"
        );

        let of_system = identity([2; 32], vec![kem_key(bound_to_key_exchange())]);
        assert!(
            key_exchange_recipient_key_in(other_type, &of_system, RECIPIENT_KEY_ID)
                .expect_err("bound to the system contract, not the declaring one")
                .to_string()
                .contains("keyRequirements boundTo keyExchange")
        );
    }

    /// A document that is not a key exchange the contract stores does not read as one.
    #[test]
    fn should_refuse_a_document_that_is_not_a_key_exchange() {
        let document = built(&mut StdRng::seed_from_u64(1)).document;
        assert!(KeyExchange::from_document(&document).is_ok());

        for name in [
            properties::TO_USER_ID,
            properties::RECIPIENT_KEY_INDEX,
            properties::KEM_CIPHERTEXT,
            properties::SENDER_RECOVERY,
        ] {
            assert!(matches!(
                KeyExchange::from_document(&with_property(document.clone(), name, None)),
                Err(KeyExchangeError::MissingProperty(missing)) if missing == name
            ));
        }
        for (name, value) in [
            (properties::TO_USER_ID, Value::U32(1)),
            (
                properties::RECIPIENT_KEY_INDEX,
                Value::Text("5".to_string()),
            ),
            (properties::KEM_CIPHERTEXT, Value::Bytes(vec![0; 1136])),
            (properties::SENDER_RECOVERY, Value::Bytes(vec![0; 61])),
        ] {
            assert!(matches!(
                KeyExchange::from_document(&with_property(document.clone(), name, Some(value))),
                Err(KeyExchangeError::InvalidProperty { property, .. }) if property == name
            ));
        }
    }

    /// An exchange is between its two identities in either order, and between no others.
    #[test]
    fn should_tell_whether_an_exchange_is_between_two_identities() {
        let key_exchange =
            KeyExchange::from_document(&built(&mut StdRng::seed_from_u64(1)).document)
                .expect("it reads");
        let (alice, bob, carol) = (owner_id(), recipient().id(), Identifier::new([3; 32]));
        assert!(key_exchange.is_between(&alice, &bob));
        assert!(key_exchange.is_between(&bob, &alice));
        assert!(!key_exchange.is_between(&alice, &carol));
        assert!(!key_exchange.is_between(&carol, &bob));
        assert!(!key_exchange.is_between(&alice, &alice));
    }

    /// An exchange keys a new document only while the recipient still holds the key it was
    /// written to as one an exchange is written to: not once that key is disabled, even with
    /// a new key beside it, and not for another identity.
    #[test]
    fn should_key_new_documents_only_while_the_recipient_key_is_enabled() {
        let key_exchange =
            KeyExchange::from_document(&built(&mut StdRng::seed_from_u64(1)).document)
                .expect("it reads");
        assert!(key_exchange.is_usable_for_new_documents(&recipient()));

        let kem_key = |id| {
            key(
                id,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                bound_to_key_exchange(),
                encapsulation_key(),
            )
        };
        let mut disabled = kem_key(RECIPIENT_KEY_ID);
        let IdentityPublicKey::V0(v0) = &mut disabled else {
            panic!("a v0 key");
        };
        v0.disabled_at = Some(1);
        let rotated = identity([2; 32], vec![disabled, kem_key(RECIPIENT_KEY_ID + 1)]);
        assert!(!key_exchange.is_usable_for_new_documents(&rotated));

        let someone_else = identity([3; 32], vec![kem_key(RECIPIENT_KEY_ID)]);
        assert!(!key_exchange.is_usable_for_new_documents(&someone_else));
    }

    /// The query for the exchanges of a pair names the writer and the other party and goes
    /// newest first, through the index the contract has for it.
    #[test]
    fn should_query_the_exchanges_of_a_pair_newest_first() {
        let contract = Arc::new(contract());
        let (alice, bob) = (owner_id(), recipient().id());
        let query =
            key_exchanges_from_to_query(Arc::clone(&contract), alice, bob).expect("the query");
        assert_eq!(query.document_type_name, KEY_EXCHANGE_DOCUMENT_TYPE_NAME);
        assert_eq!(query.limit, 100);
        let clauses: Vec<(&str, Value)> = query
            .where_clauses
            .iter()
            .map(|clause| (clause.field.as_str(), clause.value.clone()))
            .collect();
        assert_eq!(
            clauses,
            vec![
                ("$ownerId", platform_value!(alice)),
                ("toUserId", platform_value!(bob)),
            ]
        );
        assert_eq!(query.order_by_clauses.len(), 1);
        assert_eq!(query.order_by_clauses[0].field, "$createdAt");
        assert!(!query.order_by_clauses[0].ascending);

        let document_type = contract
            .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .expect("keyExchange");
        let index = &document_type.indexes()[indexes::BY_PAIR];
        let indexed: Vec<&str> = index
            .properties
            .iter()
            .map(|property| property.name.as_str())
            .collect();
        assert_eq!(indexed, vec!["$ownerId", "toUserId", "$createdAt"]);
    }

    /// Neither secret shows when the recovery is printed.
    #[test]
    fn should_not_show_the_recovery_secret_when_debug_printed() {
        assert_eq!(format!("{:?}", secret()), "SenderRecovery::Secret(..)");
        assert_eq!(
            format!("{:?}", SenderRecovery::Key(Zeroizing::new([1; 32]))),
            "SenderRecovery::Key(..)"
        );
    }
}
