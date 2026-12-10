//! Hybrid DashPay contact requests: telling one from a classical request, and the key of one.
//!
//! A classical contact request (DIP-15) encrypts its private fields under the shared key of a
//! secp256k1 key exchange between a key of the sender and a key of the recipient. Whoever can
//! recover a secp256k1 private key from its public key reads it.
//!
//! From protocol version 16 DashPay (v4) has a hybrid contact request, a document type of its
//! own, `contactRequestV2`. The sender encapsulates to the recipient's `ML_KEM_768_ECDH_P384`
//! identity key, the composite of ML-KEM-768 and ECDH on P-384, and the request has every
//! property of a `contactRequest` and two more, both required:
//!
//! * `kemCiphertext`, the 1,137-byte ciphertext of that encapsulation, and
//! * `senderRecovery`, the 32-byte secret of the encapsulation encrypted to the sender, 60
//!   bytes, because a key encapsulation leaves the sender nothing to compute the secret from
//!   again.
//!
//! `contactRequest` does not change, and a wallet lists its contacts from both types.
//!
//! The request key, made from the secret, the ciphertext and the two identity ids, takes the
//! place of the DIP-15 shared key: `encryptedPublicKey`, `encryptedAccountLabel` and
//! `encryptedShieldedAddress` keep their formats, so `platform_encryption`'s
//! `decrypt_extended_public_key`, `decrypt_account_label` and `decrypt_shielded_address` read
//! them under it. `recipientKeyIndex` names the recipient's `ML_KEM_768_ECDH_P384` decryption
//! key and `senderKeyIndex` the sender's own, the key the recipient encrypts its answer to; no
//! secp256k1 key takes part.
//!
//! * [`ContactRequestKind`] says which kind a stored request is, and names the document type
//!   of each kind.
//! * [`hybrid_contact_request_key_for_recipient`] decapsulates with the recipient's private
//!   key; [`hybrid_contact_request_key_from_shared_secret`] is for a recipient whose key never
//!   leaves a signer.
//! * [`hybrid_contact_request_key_for_sender`] opens `senderRecovery`, on any device restored
//!   from the sender's seed.
//!
//! A request is built as a hybrid one by [`EcdhProvider::KeyEncapsulation`].
//!
//! The formulas are in `platform_encryption` (its `hybrid_contact_request` module). The key
//! encapsulation is a standard one; the request key and the recovery field around it are new
//! compositions that have not been reviewed by a cryptographer.
//!
//! [`EcdhProvider::KeyEncapsulation`]: super::EcdhProvider::KeyEncapsulation

use crate::Error;
use dpp::dashcore::key::rand::RngCore;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose};
use dpp::platform_value::Value;
use dpp::prelude::Identifier;
use dpp::util::ml_kem_768_ecdh_p384::{self, MlKem768EcdhP384Error};
use platform_encryption::{
    contact_request_sender_recovery_key, hybrid_contact_request_key,
    open_contact_request_sender_recovery, seal_contact_request_sender_recovery, CryptoError,
    CONTACT_REQUEST_KEM_CIPHERTEXT_LEN, CONTACT_REQUEST_KEM_SHARED_SECRET_LEN,
    CONTACT_REQUEST_SENDER_RECOVERY_LEN, CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN,
};
use std::collections::BTreeMap;
use std::fmt;
use zeroize::Zeroizing;

/// The DashPay document type of a classical contact request.
pub(super) const CONTACT_REQUEST: &str = "contactRequest";

/// The DashPay document type of a hybrid contact request. DashPay has it from v4, at protocol
/// version 16.
pub const HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME: &str = "contactRequestV2";

/// The property of a hybrid request that carries the ciphertext of its key encapsulation. The
/// hybrid type requires it and `contactRequest` does not take it.
pub(super) const KEM_CIPHERTEXT: &str = "kemCiphertext";

/// The property of a hybrid request that carries the secret of its key encapsulation,
/// encrypted to the sender.
pub(super) const SENDER_RECOVERY: &str = "senderRecovery";

/// The property of a request of either type that names the recipient.
const TO_USER_ID: &str = "toUserId";

// `platform_encryption` fixes the sizes of the two properties it builds on; they are the sizes
// of the encapsulation dpp runs.
const _: () = assert!(CONTACT_REQUEST_KEM_CIPHERTEXT_LEN == ml_kem_768_ecdh_p384::CIPHERTEXT_SIZE);
const _: () =
    assert!(CONTACT_REQUEST_KEM_SHARED_SECRET_LEN == ml_kem_768_ecdh_p384::SHARED_SECRET_SIZE);

/// How the encrypted properties of a contact request are keyed. Each kind is a document type
/// of DashPay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactRequestKind {
    /// A `contactRequest`, under the DIP-15 shared key: the secp256k1 key exchange of the
    /// sender's key `senderKeyIndex` and the recipient's key `recipientKeyIndex`.
    Classical,
    /// A `contactRequestV2`, under the request key of an ML-KEM-768 and ECDH P-384 key
    /// encapsulation to the recipient's key `recipientKeyIndex`, whose ciphertext the request
    /// carries.
    Hybrid,
}

impl ContactRequestKind {
    /// The DashPay document type the requests of this kind are documents of, which a query
    /// for them names.
    pub fn document_type_name(self) -> &'static str {
        match self {
            ContactRequestKind::Classical => CONTACT_REQUEST,
            ContactRequestKind::Hybrid => HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
        }
    }

    /// The kind of the contact request `document`, for a caller that holds a request and not
    /// the name of the type it was read as: hybrid when it carries `kemCiphertext`.
    pub fn of(document: &Document) -> Self {
        Self::of_properties(document.properties())
    }

    /// The kind of the contact request whose properties these are: hybrid when they hold
    /// `kemCiphertext`, which the hybrid type requires and `contactRequest` does not take, so
    /// the properties of a stored request tell its type.
    pub fn of_properties(properties: &BTreeMap<String, Value>) -> Self {
        if properties.contains_key(KEM_CIPHERTEXT) {
            ContactRequestKind::Hybrid
        } else {
            ContactRequestKind::Classical
        }
    }
}

/// Whether `dashpay`, a DashPay contract, has hybrid contact requests: the document type
/// `contactRequestV2` with the two properties a hybrid request carries. It comes with DashPay
/// v4 at protocol version 16.
///
/// The contract is asked here alone, so the SDK, which refuses to build a hybrid request
/// against a contract without the type, and a wallet that reads the network's contract to
/// choose the kind of request it sends cannot come to differ on what the type is.
pub fn dashpay_contact_requests_can_be_hybrid(dashpay: &DataContract) -> bool {
    dashpay
        .document_type_for_name(HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
        .is_ok_and(carries_hybrid_properties)
}

/// Whether `contact_request_document_type` has the two properties of a hybrid request: it is
/// the hybrid type, since `contactRequest` has neither.
pub(super) fn carries_hybrid_properties(contact_request_document_type: DocumentTypeRef) -> bool {
    let properties = contact_request_document_type.properties();
    properties.contains_key(KEM_CIPHERTEXT) && properties.contains_key(SENDER_RECOVERY)
}

/// What the sender's wallet gives to seal the `senderRecovery` of a hybrid request, and to open
/// it again.
///
/// Both variants hold 32 bytes that are wiped when dropped.
#[derive(Clone)]
pub enum SenderRecovery {
    /// The wallet's sender recovery secret: 32 bytes derived from the seed by hardened
    /// derivation, never from a key whose public half is published. The SDK derives the
    /// recovery key of the request's sender and recipient from it. It opens every hybrid
    /// request the wallet sent, so it is as sensitive as the seed.
    Secret(Zeroizing<[u8; 32]>),
    /// The recovery key of this request's sender and recipient, which the wallet derived from
    /// its sender recovery secret itself
    /// (`platform_encryption::contact_request_sender_recovery_key`). For a wallet that keeps
    /// the secret away from the SDK, as a wallet that does its own secp256k1 key exchange keeps
    /// its private key: this key opens the requests of one pair only.
    Key(Zeroizing<[u8; 32]>),
}

impl SenderRecovery {
    /// The key that seals and opens the `senderRecovery` of the requests `owner_id` writes to
    /// `to_user_id`.
    fn key(&self, owner_id: &Identifier, to_user_id: &Identifier) -> Zeroizing<[u8; 32]> {
        match self {
            SenderRecovery::Secret(secret) => Zeroizing::new(contact_request_sender_recovery_key(
                secret,
                owner_id.as_bytes(),
                to_user_id.as_bytes(),
            )),
            SenderRecovery::Key(key) => key.clone(),
        }
    }
}

/// Names the variant and never the bytes: they open the wallet's sent requests.
impl fmt::Debug for SenderRecovery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SenderRecovery::Secret(_) => "SenderRecovery::Secret(..)",
            SenderRecovery::Key(_) => "SenderRecovery::Key(..)",
        })
    }
}

/// Why the key of a hybrid contact request could not be derived.
#[derive(Debug, thiserror::Error)]
pub enum HybridContactRequestError {
    /// The request carries no `kemCiphertext`: it is a classical request, whose key is the
    /// DIP-15 shared key.
    #[error("the contact request is a classical one: it carries no kemCiphertext")]
    NotHybrid,
    /// The request does not carry a property a hybrid request has.
    #[error("the contact request has no {0} property")]
    MissingProperty(&'static str),
    /// A property of the request holds a value of the wrong kind.
    #[error("property {property} of the contact request is malformed: {reason}")]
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
    /// `senderRecovery` has another length than 60 bytes, or does not open: it was sealed with
    /// another wallet's secret or for another recipient, or it or the `kemCiphertext` beside it
    /// was altered.
    #[error("senderRecovery cannot be opened: {0}")]
    SenderRecovery(#[source] CryptoError),
}

impl From<HybridContactRequestError> for Error {
    fn from(error: HybridContactRequestError) -> Self {
        Error::Generic(error.to_string())
    }
}

/// The bytes of the property `name` of a contact request.
fn bytes_of(
    properties: &BTreeMap<String, Value>,
    name: &'static str,
) -> Result<Vec<u8>, HybridContactRequestError> {
    properties
        .get(name)
        .ok_or(HybridContactRequestError::MissingProperty(name))?
        .to_binary_bytes()
        .map_err(|e| HybridContactRequestError::InvalidProperty {
            property: name,
            reason: e.to_string(),
        })
}

/// The `kemCiphertext` of a hybrid request, and the recipient its `toUserId` names. A request
/// without the ciphertext is a classical one.
fn kem_ciphertext_and_recipient(
    document: &Document,
) -> Result<([u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN], Identifier), HybridContactRequestError> {
    let properties = document.properties();
    if ContactRequestKind::of_properties(properties) != ContactRequestKind::Hybrid {
        return Err(HybridContactRequestError::NotHybrid);
    }
    let kem_ciphertext = bytes_of(properties, KEM_CIPHERTEXT)?;
    // The size is the encapsulation's to judge, so its error is the one reported.
    let kem_ciphertext = kem_ciphertext.as_slice().try_into().map_err(|_| {
        HybridContactRequestError::KeyEncapsulation(MlKem768EcdhP384Error::InvalidCiphertextSize(
            kem_ciphertext.len(),
        ))
    })?;
    let to_user_id = properties
        .get(TO_USER_ID)
        .ok_or(HybridContactRequestError::MissingProperty(TO_USER_ID))?
        .to_identifier()
        .map_err(|e| HybridContactRequestError::InvalidProperty {
            property: TO_USER_ID,
            reason: e.to_string(),
        })?;
    Ok((kem_ciphertext, to_user_id))
}

/// The key of the hybrid contact request `document`, for its recipient: the key that decrypts
/// its `encryptedPublicKey`, `encryptedAccountLabel` and `encryptedShieldedAddress`.
///
/// `recipient_private_key` is the private key of the recipient's `ML_KEM_768_ECDH_P384` key
/// the request's `recipientKeyIndex` names: the 64-byte ML-KEM seed, then the 48-byte P-384
/// scalar.
///
/// A ciphertext made for another key decapsulates too, to a secret that is nobody's, so the
/// wrong private key gives a key and no error. It shows when the fields do not decrypt: the
/// caller checks that `encryptedPublicKey` decrypts to a well-formed 69-byte key, as it does
/// for a classical request.
pub fn hybrid_contact_request_key_for_recipient(
    document: &Document,
    recipient_private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
) -> Result<Zeroizing<[u8; 32]>, HybridContactRequestError> {
    let (kem_ciphertext, to_user_id) = kem_ciphertext_and_recipient(document)?;
    let shared_secret = ml_kem_768_ecdh_p384::decapsulate(&kem_ciphertext, recipient_private_key)?;
    Ok(request_key(
        &shared_secret,
        &kem_ciphertext,
        document,
        &to_user_id,
    ))
}

/// The key of the hybrid contact request `document` from the shared secret of its
/// `kemCiphertext`, for a recipient whose private key stays in a signer: the signer
/// decapsulates the ciphertext and hands the 32-byte secret over.
pub fn hybrid_contact_request_key_from_shared_secret(
    document: &Document,
    shared_secret: &[u8; CONTACT_REQUEST_KEM_SHARED_SECRET_LEN],
) -> Result<Zeroizing<[u8; 32]>, HybridContactRequestError> {
    let (kem_ciphertext, to_user_id) = kem_ciphertext_and_recipient(document)?;
    Ok(request_key(
        shared_secret,
        &kem_ciphertext,
        document,
        &to_user_id,
    ))
}

/// The key of the hybrid contact request `document`, for its sender: `sender_recovery` opens
/// the request's `senderRecovery` to the shared secret, which gives the request key again. A
/// wallet restored from its seed reads the requests it sent this way.
///
/// The recovery field is authenticated, so another wallet's secret, the key of another
/// recipient and an altered request are refused
/// ([`HybridContactRequestError::SenderRecovery`]) and never give a wrong key.
pub fn hybrid_contact_request_key_for_sender(
    document: &Document,
    sender_recovery: &SenderRecovery,
) -> Result<Zeroizing<[u8; 32]>, HybridContactRequestError> {
    let (kem_ciphertext, to_user_id) = kem_ciphertext_and_recipient(document)?;
    let field = bytes_of(document.properties(), SENDER_RECOVERY)?;
    let recovery_key = sender_recovery.key(&document.owner_id(), &to_user_id);
    let shared_secret = Zeroizing::new(
        open_contact_request_sender_recovery(&recovery_key, &field, &kem_ciphertext)
            .map_err(HybridContactRequestError::SenderRecovery)?,
    );
    Ok(request_key(
        &shared_secret,
        &kem_ciphertext,
        document,
        &to_user_id,
    ))
}

fn request_key(
    shared_secret: &[u8; CONTACT_REQUEST_KEM_SHARED_SECRET_LEN],
    kem_ciphertext: &[u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN],
    document: &Document,
    to_user_id: &Identifier,
) -> Zeroizing<[u8; 32]> {
    Zeroizing::new(hybrid_contact_request_key(
        shared_secret,
        kem_ciphertext,
        document.owner_id().as_bytes(),
        to_user_id.as_bytes(),
    ))
}

/// What a hybrid request is built from: its key and the two properties it carries beside those
/// a classical request has.
pub(super) struct HybridRequestKeying {
    /// The request key, which encrypts the request's private fields.
    pub(super) key: Zeroizing<[u8; 32]>,
    /// The request's `kemCiphertext`.
    pub(super) kem_ciphertext: Vec<u8>,
    /// The request's `senderRecovery`.
    pub(super) sender_recovery: [u8; CONTACT_REQUEST_SENDER_RECOVERY_LEN],
}

/// The key of an identity a hybrid request names: its `ML_KEM_768_ECDH_P384` decryption key
/// `key_id`, enabled. `whose` is "sender" or "recipient", for the refusal.
///
/// This is what the SDK is willing to write. A request is immutable and consensus checks
/// neither key index, so no later reader can repair a request that names a key of another
/// type, a key its owner disabled, or a key registered to encrypt with and not to decrypt with.
fn hybrid_key<'a>(
    identity: &'a Identity,
    key_id: KeyID,
    whose: &str,
) -> Result<&'a IdentityPublicKey, Error> {
    let key = identity.public_keys().get(&key_id).ok_or_else(|| {
        Error::Generic(format!(
            "the {whose} identity {} has no key {key_id}",
            identity.id()
        ))
    })?;
    let refusal = if key.key_type() != KeyType::ML_KEM_768_ECDH_P384 {
        format!("is an {} key", key.key_type())
    } else if key.purpose() != Purpose::DECRYPTION {
        format!("has purpose {}", key.purpose().wire_name())
    } else if key.disabled_at().is_some() {
        "is disabled".to_string()
    } else {
        return Ok(key);
    };
    Err(Error::Generic(format!(
        "a hybrid contact request names an enabled ML_KEM_768_ECDH_P384 decryption key of the \
         {whose}, and the {whose} key {key_id} {refusal}"
    )))
}

/// Whether `key` is one a classical request cannot be keyed with and a hybrid one is: an
/// `ML_KEM_768_ECDH_P384` key.
pub(super) fn is_hybrid_key(key: &IdentityPublicKey) -> bool {
    key.key_type() == KeyType::ML_KEM_768_ECDH_P384
}

/// Encapsulates to the recipient's key and seals the secret for the sender: the keying of a
/// hybrid request from `sender` to `recipient`.
///
/// `recipient_key_id` must name an enabled `ML_KEM_768_ECDH_P384` decryption key of the
/// recipient, and `sender_key_id` one of the sender, the key the recipient encrypts its answer
/// to. `contact_request_document_type` must have the two hybrid properties. The randomness of
/// the encapsulation and the nonce of the recovery field are drawn from `rng`, fresh on every
/// call, a retry included.
pub(super) fn hybrid_request_keying(
    contact_request_document_type: DocumentTypeRef,
    sender: &Identity,
    sender_key_id: KeyID,
    recipient: &Identity,
    recipient_key_id: KeyID,
    sender_recovery: &SenderRecovery,
    rng: &mut impl RngCore,
) -> Result<HybridRequestKeying, Error> {
    if !carries_hybrid_properties(contact_request_document_type) {
        return Err(Error::Generic(format!(
            "this contact request was prepared as a {}, which has no {KEM_CIPHERTEXT} and \
             {SENDER_RECOVERY}; a hybrid request is a {HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME}, \
             prepared with prepare_hybrid_contact_request",
            contact_request_document_type.name()
        )));
    }
    hybrid_key(sender, sender_key_id, "sender")?;
    let recipient_key = hybrid_key(recipient, recipient_key_id, "recipient")?;

    let mut randomness = Zeroizing::new([0u8; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE]);
    rng.fill_bytes(randomness.as_mut_slice());
    let (kem_ciphertext, shared_secret) = ml_kem_768_ecdh_p384::encapsulate_deterministic(
        recipient_key.data().as_slice(),
        &randomness,
    )
    .map_err(|e| {
        Error::Generic(format!(
            "the recipient key {recipient_key_id} cannot be encapsulated to: {e}"
        ))
    })?;
    let ciphertext: &[u8; CONTACT_REQUEST_KEM_CIPHERTEXT_LEN] =
        kem_ciphertext.as_slice().try_into().map_err(|_| {
            Error::Generic(format!(
                "the key encapsulation gave a ciphertext of {} bytes",
                kem_ciphertext.len()
            ))
        })?;

    let (owner_id, to_user_id) = (sender.id(), recipient.id());
    let key = Zeroizing::new(hybrid_contact_request_key(
        &shared_secret,
        ciphertext,
        owner_id.as_bytes(),
        to_user_id.as_bytes(),
    ));
    let mut nonce = [0u8; CONTACT_REQUEST_SENDER_RECOVERY_NONCE_LEN];
    rng.fill_bytes(&mut nonce);
    let sender_recovery = seal_contact_request_sender_recovery(
        &sender_recovery.key(&owner_id, &to_user_id),
        &nonce,
        ciphertext,
        &shared_secret,
    );
    Ok(HybridRequestKeying {
        key,
        kem_ciphertext,
        sender_recovery,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::dashcore::hashes::sha256;
    use dpp::document::DocumentV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::SecurityLevel;
    use dpp::platform_value::BinaryData;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use platform_encryption::{decrypt_extended_public_key, encrypt_extended_public_key};

    const SENDER_ID: [u8; 32] = [1; 32];
    const RECIPIENT_ID: [u8; 32] = [2; 32];

    /// The id of the `ML_KEM_768_ECDH_P384` decryption key of the sender, and of the recipient.
    const SENDER_KEY_ID: KeyID = 7;
    const RECIPIENT_KEY_ID: KeyID = 8;

    /// The private key of the recipient's key: the seed `07…07`, then the scalar `07…07`. The
    /// one `dpp::util::ml_kem_768_ecdh_p384` pins its vectors with.
    const RECIPIENT_PRIVATE_KEY: [u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] =
        [7; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE];

    const RECOVERY_SECRET: [u8; 32] = [0x44; 32];

    // What a request built from the inputs above with a random source that gives only the
    // byte 9 holds: the encapsulation randomness is then `09…09`, whose ciphertext and shared
    // secret `dpp::util::ml_kem_768_ecdh_p384` pins, and the nonce is `09…09`. The request key
    // and the recovery field were computed outside Rust from that ciphertext and secret, with
    // Python's hashlib for SHA-256 and ChaCha20-Poly1305 written from RFC 8439.
    const KEM_CIPHERTEXT_SHA256: &str =
        "b60676a9189d53b562fa0cf8862d772c168cb9fd914edf0868a4453d77210df0";
    const REQUEST_KEY: &str = "6ef1e57d9284b69cb82c44dce674ff8c28638d6b20d0368ce56cf10ffb65eab5";
    const SENDER_RECOVERY_FIELD: &str = "090909090909090909090909f6833fcd5aadd7e519956c427424b67b\
                                         326db872ede63d99bcce536a9d3afed56e11d6f72deb27dce8d007cb\
                                         6ac69849";

    /// A random source that gives one byte, for the pinned request. Never one to build a
    /// request with: its nonce and its encapsulation randomness repeat.
    struct OneByte(u8);

    impl RngCore for OneByte {
        fn next_u32(&mut self) -> u32 {
            u32::from_le_bytes([self.0; 4])
        }

        fn next_u64(&mut self) -> u64 {
            u64::from_le_bytes([self.0; 8])
        }

        fn fill_bytes(&mut self, destination: &mut [u8]) {
            destination.fill(self.0);
        }
    }

    /// A random source that counts, so that two requests built with it differ as two built
    /// with the system's do.
    struct Counting(u8);

    impl RngCore for Counting {
        fn next_u32(&mut self) -> u32 {
            let mut bytes = [0u8; 4];
            self.fill_bytes(&mut bytes);
            u32::from_le_bytes(bytes)
        }

        fn next_u64(&mut self) -> u64 {
            let mut bytes = [0u8; 8];
            self.fill_bytes(&mut bytes);
            u64::from_le_bytes(bytes)
        }

        fn fill_bytes(&mut self, destination: &mut [u8]) {
            for byte in destination {
                self.0 = self.0.wrapping_add(1);
                *byte = self.0;
            }
        }
    }

    fn dashpay(protocol_version: u32) -> DataContract {
        load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(protocol_version).expect("a known protocol version"),
        )
        .expect("the DashPay contract loads")
    }

    fn latest_dashpay() -> DataContract {
        dashpay(PlatformVersion::latest().protocol_version)
    }

    fn key(id: KeyID, key_type: KeyType, purpose: Purpose, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(data),
            disabled_at: None,
        })
    }

    /// The `ML_KEM_768_ECDH_P384` decryption key `id` of the private key whose every byte is
    /// `private_key_byte`.
    fn hybrid_decryption_key(id: KeyID, private_key_byte: u8) -> IdentityPublicKey {
        key(
            id,
            KeyType::ML_KEM_768_ECDH_P384,
            Purpose::DECRYPTION,
            ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                &[private_key_byte; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
            )
            .expect("an encapsulation key"),
        )
    }

    fn identity(id: [u8; 32], keys: Vec<IdentityPublicKey>) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from(id),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision: 0,
        })
    }

    fn sender() -> Identity {
        identity(SENDER_ID, vec![hybrid_decryption_key(SENDER_KEY_ID, 5)])
    }

    fn recipient() -> Identity {
        identity(
            RECIPIENT_ID,
            vec![hybrid_decryption_key(RECIPIENT_KEY_ID, 7)],
        )
    }

    fn secret() -> SenderRecovery {
        SenderRecovery::Secret(Zeroizing::new(RECOVERY_SECRET))
    }

    /// The keying of a request from [`sender`] to [`recipient`], with `rng`.
    fn keying(rng: &mut impl RngCore) -> HybridRequestKeying {
        let contract = latest_dashpay();
        hybrid_request_keying(
            contract
                .document_type_for_name(HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
                .expect("contactRequestV2"),
            &sender(),
            SENDER_KEY_ID,
            &recipient(),
            RECIPIENT_KEY_ID,
            &secret(),
            rng,
        )
        .expect("the request is keyed")
    }

    /// The stored contact request of `keying`, from [`sender`] to [`recipient`], whose
    /// `encryptedPublicKey` holds `xpub` under the request key.
    fn stored_request(keying: &HybridRequestKeying, xpub: &[u8]) -> Document {
        Document::V0(DocumentV0 {
            owner_id: Identifier::from(SENDER_ID),
            properties: BTreeMap::from([
                (TO_USER_ID.to_string(), Value::Identifier(RECIPIENT_ID)),
                (
                    "encryptedPublicKey".to_string(),
                    Value::Bytes(encrypt_extended_public_key(&keying.key, &[3; 16], xpub)),
                ),
                ("senderKeyIndex".to_string(), Value::U32(SENDER_KEY_ID)),
                (
                    "recipientKeyIndex".to_string(),
                    Value::U32(RECIPIENT_KEY_ID),
                ),
                ("accountReference".to_string(), Value::U32(0)),
                (
                    KEM_CIPHERTEXT.to_string(),
                    Value::Bytes(keying.kem_ciphertext.clone()),
                ),
                (
                    SENDER_RECOVERY.to_string(),
                    Value::Bytes(keying.sender_recovery.to_vec()),
                ),
            ]),
            ..Default::default()
        })
    }

    fn with_property(mut document: Document, name: &str, value: Option<Value>) -> Document {
        let Document::V0(v0) = &mut document;
        match value {
            Some(value) => v0.properties.insert(name.to_string(), value),
            None => v0.properties.remove(name),
        };
        document
    }

    /// Pins a whole request: what the SDK writes for fixed keys, identities, secret and
    /// randomness is what an implementation outside Rust computes from the same inputs. A
    /// change to the request key, the recovery field or how the encapsulation is called shows
    /// here, and would leave wallets unable to read each other's requests.
    #[test]
    fn should_keep_the_request_of_fixed_keys_identities_secret_and_randomness() {
        let keying = keying(&mut OneByte(9));

        assert_eq!(keying.kem_ciphertext.len(), 1137);
        assert_eq!(
            sha256::Hash::hash(&keying.kem_ciphertext).to_string(),
            KEM_CIPHERTEXT_SHA256
        );
        assert_eq!(hex::encode(*keying.key), REQUEST_KEY);
        assert_eq!(hex::encode(keying.sender_recovery), SENDER_RECOVERY_FIELD);
    }

    /// The recipient derives the request key from its private key, a signer that keeps the
    /// private key from the shared secret it decapsulates, and the sender from its recovery
    /// secret or from the recovery key of the pair. All four are the key the request was
    /// built with, which decrypts its `encryptedPublicKey`.
    #[test]
    fn should_give_the_recipient_and_the_sender_the_key_the_request_was_built_with() {
        let keying = keying(&mut Counting(0));
        let xpub = [4u8; 69];
        let request = stored_request(&keying, &xpub);
        assert_eq!(ContactRequestKind::of(&request), ContactRequestKind::Hybrid);

        let for_recipient =
            hybrid_contact_request_key_for_recipient(&request, &RECIPIENT_PRIVATE_KEY)
                .expect("the recipient derives the key");
        assert_eq!(for_recipient, keying.key);

        let shared_secret =
            ml_kem_768_ecdh_p384::decapsulate(&keying.kem_ciphertext, &RECIPIENT_PRIVATE_KEY)
                .expect("the signer decapsulates");
        assert_eq!(
            hybrid_contact_request_key_from_shared_secret(&request, &shared_secret)
                .expect("the key of the shared secret"),
            keying.key
        );

        assert_eq!(
            hybrid_contact_request_key_for_sender(&request, &secret())
                .expect("the sender recovers the key"),
            keying.key
        );
        let recovery_key = SenderRecovery::Key(Zeroizing::new(
            contact_request_sender_recovery_key(&RECOVERY_SECRET, &SENDER_ID, &RECIPIENT_ID),
        ));
        assert_eq!(
            hybrid_contact_request_key_for_sender(&request, &recovery_key)
                .expect("the sender recovers the key from the pair's recovery key"),
            keying.key
        );

        let encrypted = request
            .properties()
            .get("encryptedPublicKey")
            .expect("encryptedPublicKey")
            .to_binary_bytes()
            .expect("bytes");
        assert_eq!(
            decrypt_extended_public_key(&for_recipient, &encrypted).expect("the key decrypts"),
            xpub
        );
    }

    /// Each request encapsulates anew and draws a new nonce, a retry of the same request
    /// included: two requests between one pair share no ciphertext, key or recovery field.
    #[test]
    fn should_key_every_request_anew() {
        let mut rng = Counting(0);
        let (first, second) = (keying(&mut rng), keying(&mut rng));
        assert_ne!(first.kem_ciphertext, second.kem_ciphertext);
        assert_ne!(first.key, second.key);
        assert_ne!(first.sender_recovery[..12], second.sender_recovery[..12]);
        assert_ne!(first.sender_recovery[12..], second.sender_recovery[12..]);
    }

    /// A ciphertext made for another key decapsulates to a secret that is nobody's, so the
    /// wrong private key gives another key and no error: the fields then do not decrypt.
    #[test]
    fn should_give_another_key_for_a_private_key_that_is_not_the_recipients() {
        let keying = keying(&mut Counting(0));
        let request = stored_request(&keying, &[4u8; 69]);
        let other = hybrid_contact_request_key_for_recipient(
            &request,
            &[6; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
        )
        .expect("a ciphertext for another key decapsulates");
        assert_ne!(other, keying.key);
    }

    /// The identities are part of the key: the same ciphertext and secret under another owner
    /// or another recipient give another key, so a request copied to another pair does not
    /// read.
    #[test]
    fn should_bind_the_key_to_the_owner_and_the_recipient() {
        let keying = keying(&mut Counting(0));
        let request = stored_request(&keying, &[4u8; 69]);

        let Document::V0(mut copied) = request.clone();
        copied.owner_id = Identifier::from([3; 32]);
        assert_ne!(
            hybrid_contact_request_key_for_recipient(&Document::V0(copied), &RECIPIENT_PRIVATE_KEY)
                .expect("a key"),
            keying.key
        );

        let to_another = with_property(request, TO_USER_ID, Some(Value::Identifier([3; 32])));
        assert_ne!(
            hybrid_contact_request_key_for_recipient(&to_another, &RECIPIENT_PRIVATE_KEY)
                .expect("a key"),
            keying.key
        );
    }

    /// The recovery field is authenticated: another wallet's secret, a request copied to
    /// another recipient or owner, and a changed ciphertext or field are refused, never read
    /// to a wrong key.
    #[test]
    fn should_not_recover_a_request_with_another_secret_or_once_it_was_changed() {
        let keying = keying(&mut Counting(0));
        let request = stored_request(&keying, &[4u8; 69]);
        let refused = |request: &Document, sender_recovery: &SenderRecovery| {
            matches!(
                hybrid_contact_request_key_for_sender(request, sender_recovery),
                Err(HybridContactRequestError::SenderRecovery(
                    CryptoError::DecryptionFailed
                ))
            )
        };

        assert!(refused(
            &request,
            &SenderRecovery::Secret(Zeroizing::new([0x45; 32]))
        ));
        assert!(refused(
            &with_property(
                request.clone(),
                TO_USER_ID,
                Some(Value::Identifier([3; 32]))
            ),
            &secret()
        ));
        let Document::V0(mut copied) = request.clone();
        copied.owner_id = Identifier::from([3; 32]);
        assert!(refused(&Document::V0(copied), &secret()));

        let mut ciphertext = keying.kem_ciphertext.clone();
        ciphertext[0] ^= 1;
        assert!(refused(
            &with_property(
                request.clone(),
                KEM_CIPHERTEXT,
                Some(Value::Bytes(ciphertext))
            ),
            &secret()
        ));
        let mut field = keying.sender_recovery.to_vec();
        field[59] ^= 1;
        assert!(refused(
            &with_property(request.clone(), SENDER_RECOVERY, Some(Value::Bytes(field))),
            &secret()
        ));

        // A field of another length is told apart from one that does not open.
        assert!(matches!(
            hybrid_contact_request_key_for_sender(
                &with_property(
                    request,
                    SENDER_RECOVERY,
                    Some(Value::Bytes(keying.sender_recovery[..44].to_vec()))
                ),
                &secret()
            ),
            Err(HybridContactRequestError::SenderRecovery(
                CryptoError::InvalidSenderRecoveryLength(44)
            ))
        ));
    }

    /// A request without `kemCiphertext` is a classical one, whose key is the DIP-15 shared
    /// key: none of the three functions makes a key for it.
    #[test]
    fn should_tell_a_classical_request_from_a_hybrid_one() {
        let keying = keying(&mut Counting(0));
        let hybrid = stored_request(&keying, &[4u8; 69]);
        let classical = with_property(
            with_property(hybrid.clone(), KEM_CIPHERTEXT, None),
            SENDER_RECOVERY,
            None,
        );

        assert_eq!(ContactRequestKind::of(&hybrid), ContactRequestKind::Hybrid);
        assert_eq!(
            ContactRequestKind::of(&classical),
            ContactRequestKind::Classical
        );
        assert!(matches!(
            hybrid_contact_request_key_for_recipient(&classical, &RECIPIENT_PRIVATE_KEY),
            Err(HybridContactRequestError::NotHybrid)
        ));
        assert!(matches!(
            hybrid_contact_request_key_from_shared_secret(&classical, &[0; 32]),
            Err(HybridContactRequestError::NotHybrid)
        ));
        assert!(matches!(
            hybrid_contact_request_key_for_sender(&classical, &secret()),
            Err(HybridContactRequestError::NotHybrid)
        ));
    }

    /// Consensus holds a stored request to both properties at their sizes. A document that is
    /// not a stored request is refused with the error of what is wrong with it.
    #[test]
    fn should_refuse_a_hybrid_request_that_is_not_one_consensus_stores() {
        let keying = keying(&mut Counting(0));
        let request = stored_request(&keying, &[4u8; 69]);

        assert!(matches!(
            hybrid_contact_request_key_for_recipient(
                &with_property(
                    request.clone(),
                    KEM_CIPHERTEXT,
                    Some(Value::Bytes(keying.kem_ciphertext[..1088].to_vec()))
                ),
                &RECIPIENT_PRIVATE_KEY
            ),
            Err(HybridContactRequestError::KeyEncapsulation(
                MlKem768EcdhP384Error::InvalidCiphertextSize(1088)
            ))
        ));
        assert!(matches!(
            hybrid_contact_request_key_for_sender(
                &with_property(request.clone(), SENDER_RECOVERY, None),
                &secret()
            ),
            Err(HybridContactRequestError::MissingProperty(SENDER_RECOVERY))
        ));
        assert!(matches!(
            hybrid_contact_request_key_for_recipient(
                &with_property(request.clone(), TO_USER_ID, None),
                &RECIPIENT_PRIVATE_KEY
            ),
            Err(HybridContactRequestError::MissingProperty(TO_USER_ID))
        ));
        // A private key whose P-384 half is no scalar of the curve.
        assert!(matches!(
            hybrid_contact_request_key_for_recipient(
                &request,
                &[0xff; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE]
            ),
            Err(HybridContactRequestError::KeyEncapsulation(
                MlKem768EcdhP384Error::InvalidPrivateKey
            ))
        ));
    }

    /// The two keys a hybrid request names are enabled `ML_KEM_768_ECDH_P384` decryption keys:
    /// the recipient's to encapsulate to, the sender's for the recipient's answer. A request
    /// is immutable, so one that names another key is refused before it is built.
    #[test]
    fn should_refuse_to_key_a_request_that_names_a_key_of_another_kind() {
        let contract = latest_dashpay();
        let contact_request = contract
            .document_type_for_name(HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
            .expect("contactRequestV2");
        let hybrid_data = hybrid_decryption_key(0, 7).data().to_vec();
        let disabled = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: RECIPIENT_KEY_ID,
            purpose: Purpose::DECRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ML_KEM_768_ECDH_P384,
            read_only: false,
            data: BinaryData::new(hybrid_data.clone()),
            disabled_at: Some(1),
        });

        for (unfit, expected) in [
            (
                key(
                    RECIPIENT_KEY_ID,
                    KeyType::ECDSA_SECP256K1,
                    Purpose::DECRYPTION,
                    vec![2; 33],
                ),
                "is an ECDSA_SECP256K1 key",
            ),
            (
                key(
                    RECIPIENT_KEY_ID,
                    KeyType::ML_KEM_768,
                    Purpose::DECRYPTION,
                    hybrid_data[..1184].to_vec(),
                ),
                "is an ML_KEM_768 key",
            ),
            (
                key(
                    RECIPIENT_KEY_ID,
                    KeyType::ML_KEM_768_ECDH_P384,
                    Purpose::ENCRYPTION,
                    hybrid_data.clone(),
                ),
                "has purpose encryption",
            ),
            (disabled, "is disabled"),
        ] {
            // As the recipient's key, then as the sender's.
            for (sender, recipient, whose) in [
                (
                    sender(),
                    identity(RECIPIENT_ID, vec![unfit.clone()]),
                    "recipient",
                ),
                (
                    identity(SENDER_ID, vec![unfit.clone()]),
                    recipient(),
                    "sender",
                ),
            ] {
                let sender_key_id = if whose == "sender" {
                    RECIPIENT_KEY_ID
                } else {
                    SENDER_KEY_ID
                };
                let refusal = hybrid_request_keying(
                    contact_request,
                    &sender,
                    sender_key_id,
                    &recipient,
                    RECIPIENT_KEY_ID,
                    &secret(),
                    &mut Counting(0),
                )
                .err()
                .unwrap_or_else(|| panic!("a {whose} key that {expected} is refused"))
                .to_string();
                assert!(refusal.contains(expected), "{refusal}");
                assert!(refusal.contains(whose), "{refusal}");
            }
        }

        let refusal = hybrid_request_keying(
            contact_request,
            &sender(),
            SENDER_KEY_ID,
            &recipient(),
            99,
            &secret(),
            &mut Counting(0),
        )
        .err()
        .expect("a key the recipient does not hold is refused")
        .to_string();
        assert!(refusal.contains("has no key 99"), "{refusal}");
    }

    /// DashPay v4, at protocol version 16, has the hybrid type; DashPay v3 does not. A hybrid
    /// request is keyed only as a document of that type: not as a `contactRequest`, of
    /// either version, which has no property for the ciphertext.
    #[test]
    fn should_key_a_hybrid_request_only_as_a_document_of_the_hybrid_type() {
        let latest = latest_dashpay();
        assert!(dashpay_contact_requests_can_be_hybrid(&latest));
        let v3 = dashpay(15);
        assert!(!dashpay_contact_requests_can_be_hybrid(&v3));
        assert!(v3
            .document_type_for_name(HYBRID_CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
            .is_err());

        for contract in [&latest, &v3] {
            let refusal = hybrid_request_keying(
                contract
                    .document_type_for_name(CONTACT_REQUEST)
                    .expect("contactRequest"),
                &sender(),
                SENDER_KEY_ID,
                &recipient(),
                RECIPIENT_KEY_ID,
                &secret(),
                &mut Counting(0),
            )
            .err()
            .expect("contactRequest has no hybrid properties")
            .to_string();
            assert!(refusal.contains(KEM_CIPHERTEXT), "{refusal}");
            assert!(
                refusal.contains("prepare_hybrid_contact_request"),
                "{refusal}"
            );
        }
    }

    /// Each kind names its document type, and the properties of a stored request tell its
    /// kind: the hybrid type requires `kemCiphertext` and `contactRequest` does not take it.
    #[test]
    fn should_name_the_document_type_of_each_kind() {
        assert_eq!(
            ContactRequestKind::Classical.document_type_name(),
            "contactRequest"
        );
        assert_eq!(
            ContactRequestKind::Hybrid.document_type_name(),
            "contactRequestV2"
        );

        let contract = latest_dashpay();
        for (kind, takes_ciphertext) in [
            (ContactRequestKind::Classical, false),
            (ContactRequestKind::Hybrid, true),
        ] {
            let document_type = contract
                .document_type_for_name(kind.document_type_name())
                .expect("DashPay v4 has both types");
            assert_eq!(
                document_type.properties().contains_key(KEM_CIPHERTEXT),
                takes_ciphertext
            );
            assert_eq!(
                document_type
                    .required_fields()
                    .contains(&KEM_CIPHERTEXT.to_string()),
                takes_ciphertext
            );
        }

        let keying = keying(&mut Counting(0));
        let hybrid = stored_request(&keying, &[4u8; 69]);
        assert_eq!(ContactRequestKind::of(&hybrid), ContactRequestKind::Hybrid);
        let classical = with_property(hybrid, KEM_CIPHERTEXT, None);
        assert_eq!(
            ContactRequestKind::of(&classical),
            ContactRequestKind::Classical
        );
    }

    /// The secret and the key never reach a log.
    #[test]
    fn should_not_show_the_recovery_secret_when_debug_printed() {
        assert_eq!(format!("{:?}", secret()), "SenderRecovery::Secret(..)");
        assert_eq!(
            format!("{:?}", SenderRecovery::Key(Zeroizing::new([0x44; 32]))),
            "SenderRecovery::Key(..)"
        );
    }
}
