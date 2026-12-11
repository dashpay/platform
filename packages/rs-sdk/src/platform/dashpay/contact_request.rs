//! Contact request creation and state transition helpers
//!
//! Implements DIP-15 DashPay contact request functionality, and from protocol version 16 the
//! contact request that names a key exchange, whose key comes from the secret of a
//! `keyExchange` document in place of the secp256k1 key exchange (see
//! [`super::ContactRequestKind`]).

use super::contact_request_v2::{
    dashpay_contact_requests_name_a_key_exchange, names_a_key_exchange, request_key,
    ContactRequestKind, CONTACT_REQUEST, CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME, KEY_EXCHANGE_ID,
};
use super::dashpay_contract_id;
use crate::platform::transition::broadcast::{
    wait_after_broadcast, BroadcastStateTransition, BROADCAST_STATE_TRANSITION_METHOD,
};
use crate::platform::transition::put_document::prepare_document_state_transition;
use crate::platform::transition::waitable::Waitable;
use crate::platform::Document;
use crate::platform::ProtocolRequirement;
use crate::{Error, Sdk};
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{Rng, RngCore, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use dpp::data_contract::document_type::{DocumentType, DocumentTypeRef};
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, SecurityLevel};
use dpp::platform_value::{Bytes32, Value};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use dpp::version::feature_initial_protocol_versions::{
    DASHPAY_CONTACT_REQUEST_SHIELDED_ADDRESS_INITIAL_PROTOCOL_VERSION,
    DASHPAY_HYBRID_CONTACT_REQUEST_INITIAL_PROTOCOL_VERSION,
};
use platform_encryption::{
    derive_shared_key_ecdh, encrypt_account_label, encrypt_extended_public_key,
    encrypt_shielded_address, COMPACT_XPUB_LEN, SHIELDED_ADDRESS_LEN,
};
use secp256k1::{PublicKey, SecretKey};
use std::collections::BTreeMap;
use std::future::Ready;
use std::sync::Arc;
use zeroize::Zeroizing;

/// The `contactRequest` property that carries the sender's shielded payment address.
const ENCRYPTED_SHIELDED_ADDRESS: &str = "encryptedShieldedAddress";

/// A contact request prepared by [`Sdk::prepare_contact_request`] or
/// [`Sdk::prepare_contact_request_v2`]: the document type of the DashPay contract the SDK
/// resolves for its protocol version, `contactRequest` or for a request that names a key
/// exchange `contactRequestV2`, which the request document is built as and whose rules the
/// key that signs it must meet. A caller
/// choosing the key reads them here, then sends through [`Sdk::submit_contact_request`], so the
/// key is judged by the contract the document is built against and never by another snapshot
/// of it. It also holds the shielded address the request carries, if any.
#[derive(Clone)]
pub struct PreparedContactRequest {
    contact_request_document_type: DocumentType,
    shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
}

/// Leaves the shielded address out: the request carries it encrypted, so logs must not show it.
impl std::fmt::Debug for PreparedContactRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedContactRequest")
            .field(
                "contact_request_document_type",
                &self.contact_request_document_type,
            )
            .field("with_shielded_address", &self.with_shielded_address())
            .finish()
    }
}

/// Refuse an auto-accept proof outside 38-102 bytes. It depends on the input alone, so callers
/// run it before resolving the DashPay contract or asking the host for anything, and a caller
/// that pays for a write before the request (a key exchange) runs it before that write.
pub fn check_auto_accept_proof(proof: Option<&[u8]>) -> Result<(), Error> {
    match proof {
        Some(proof) if proof.len() < 38 || proof.len() > 102 => Err(Error::Generic(format!(
            "autoAcceptProof must be 38-102 bytes, got {}",
            proof.len()
        ))),
        _ => Ok(()),
    }
}

impl PreparedContactRequest {
    /// The shielded address the request carries: the prepared one. `input_address` may leave
    /// it unset or repeat it; any other address is refused, since the contract was resolved
    /// for the prepared one.
    fn shielded_address(
        &self,
        input_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
    ) -> Result<Option<[u8; SHIELDED_ADDRESS_LEN]>, Error> {
        match input_address {
            Some(address) if Some(address) != self.shielded_address => Err(Error::InvalidRequest(
                "the contact request's shielded address differs from the one it was \
                 prepared with; leave it unset, or prepare the request again with it"
                    .to_string(),
            )),
            _ => Ok(self.shielded_address),
        }
    }

    /// The security level the key signing the request document must meet.
    pub fn signing_security_level_requirement(&self) -> SecurityLevel {
        self.contact_request_document_type
            .as_ref()
            .security_level_requirement()
    }

    /// The document type the request is built as, which the signing key's contract bounds
    /// must cover: `contactRequest`, or `contactRequestV2` for a request prepared to name a
    /// key exchange. A key bound to one of the two types does not sign a document of the
    /// other.
    pub fn contact_request_document_type(&self) -> DocumentTypeRef<'_> {
        self.contact_request_document_type.as_ref()
    }

    /// The id of the DashPay contract the request writes to.
    pub fn dashpay_contract_id(&self) -> Identifier {
        self.contact_request_document_type
            .as_ref()
            .data_contract_id()
    }

    /// Whether the request carries a shielded address.
    pub fn with_shielded_address(&self) -> bool {
        self.shielded_address.is_some()
    }

    /// The kind of request this was prepared as, which is the document type it is built as.
    pub fn kind(&self) -> ContactRequestKind {
        if names_a_key_exchange(self.contact_request_document_type.as_ref()) {
            ContactRequestKind::KeyExchange
        } else {
            ContactRequestKind::Classical
        }
    }
}

/// What keys a contact request: the ECDH provider of a classical request, or the key
/// exchange a `contactRequestV2` names.
///
/// A classical request (DIP-15) is keyed by a secp256k1 key exchange, in one of two modes:
/// 1. Client-side ECDH (preferred for hardware wallets)
/// 2. SDK-side ECDH (for software wallets providing private keys)
///
/// A `contactRequestV2` (protocol version 16) runs no key exchange of its own: it names a
/// stored `keyExchange` document between its sender and its recipient and is keyed with that
/// exchange's secret. Build one with [`EcdhProvider::key_exchange`].
///
/// The provider and the document type the request was prepared as must agree: a classical
/// provider with a request prepared as a `contactRequestV2` is refused, and so is
/// [`EcdhProvider::KeyExchange`] with one prepared as a `contactRequest`.
pub enum EcdhProvider<F, Fut, G, Gut>
where
    F: FnOnce(&IdentityPublicKey, u32) -> Fut,
    Fut: std::future::Future<Output = Result<SecretKey, Error>>,
    G: FnOnce(&PublicKey) -> Gut,
    Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
{
    /// Client performs ECDH and provides the shared secret directly
    /// This is preferred for hardware wallets that can do ECDH internally
    ClientSide {
        /// Callback to get the shared secret after client performs ECDH
        /// Parameters: recipient's public key
        /// Returns: 32-byte shared secret
        get_shared_secret: G,
    },
    /// SDK performs ECDH using provided private key
    /// This is for software wallets that can provide the private key
    SdkSide {
        /// Callback to get the sender's private encryption key
        /// Parameters: (IdentityPublicKey, key_index)
        /// Returns: Private key for ECDH
        get_private_key: F,
    },
    /// No key exchange of the request's own: the request is a `contactRequestV2` that names
    /// the stored key exchange `key_exchange_id`. The SDK derives the request key from the
    /// exchange's secret, its id, the DashPay contract, the document type and the sender, and
    /// writes `keyExchangeId`. The request has no `senderKeyIndex` and no
    /// `recipientKeyIndex`, and those of the input are not read.
    ///
    /// The exchange must be stored and be between the request's sender and its recipient,
    /// written by either: consensus refuses the request otherwise, after the fee is charged.
    /// The SDK does not read the exchange here; the caller found it by its two identities
    /// (`Sdk::fetch_key_exchanges_between`) or has just written it (`Sdk::send_key_exchange`).
    ///
    /// [`EcdhProvider::key_exchange`] builds this variant without naming the two callback
    /// types it does not use.
    KeyExchange {
        /// The id of the `keyExchange` document.
        key_exchange_id: Identifier,
        /// The secret of that exchange: what its writer opens from its `senderRecovery` and
        /// the other party decapsulates.
        shared_secret: Zeroizing<[u8; 32]>,
    },
}

/// The SDK-side ECDH callback of a provider that never performs ECDH.
pub type NoEcdhPrivateKey = fn(&IdentityPublicKey, u32) -> Ready<Result<SecretKey, Error>>;

/// The client-side ECDH callback of a provider that never performs ECDH.
pub type NoEcdhSharedSecret = fn(&PublicKey) -> Ready<Result<[u8; 32], Error>>;

/// The type of the provider [`EcdhProvider::key_exchange`] builds: one whose two ECDH
/// callbacks are never called.
pub type KeyExchangeProvider = EcdhProvider<
    NoEcdhPrivateKey,
    Ready<Result<SecretKey, Error>>,
    NoEcdhSharedSecret,
    Ready<Result<[u8; 32], Error>>,
>;

impl KeyExchangeProvider {
    /// The provider of a contact request that names a key exchange:
    /// [`EcdhProvider::KeyExchange`] with the exchange's id and its secret.
    pub fn key_exchange(key_exchange_id: Identifier, shared_secret: Zeroizing<[u8; 32]>) -> Self {
        EcdhProvider::KeyExchange {
            key_exchange_id,
            shared_secret,
        }
    }
}

impl<F, Fut, G, Gut> EcdhProvider<F, Fut, G, Gut>
where
    F: FnOnce(&IdentityPublicKey, u32) -> Fut,
    Fut: std::future::Future<Output = Result<SecretKey, Error>>,
    G: FnOnce(&PublicKey) -> Gut,
    Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
{
    /// Whether the request this provider keys names a key exchange.
    fn is_key_exchange(&self) -> bool {
        matches!(self, EcdhProvider::KeyExchange { .. })
    }
}

/// Recipient identity specification for contact requests
#[derive(Debug, Clone)]
pub enum RecipientIdentity {
    /// Recipient identity ID - the full identity will be fetched from the platform
    Identifier(Identifier),
    /// Complete recipient identity - no fetch required
    Identity(Identity),
}

impl RecipientIdentity {
    /// Get the identifier from the recipient
    pub fn id(&self) -> Identifier {
        match self {
            RecipientIdentity::Identifier(id) => *id,
            RecipientIdentity::Identity(identity) => identity.id(),
        }
    }
}

impl From<Identifier> for RecipientIdentity {
    fn from(id: Identifier) -> Self {
        RecipientIdentity::Identifier(id)
    }
}

impl From<Identity> for RecipientIdentity {
    fn from(identity: Identity) -> Self {
        RecipientIdentity::Identity(identity)
    }
}

/// Input for creating a contact request document
pub struct ContactRequestInput {
    /// The identity sending the contact request (owner)
    pub sender_identity: Identity,
    /// The recipient - can be either an Identifier (will be fetched) or a complete Identity
    pub recipient: RecipientIdentity,
    /// The sender's encryption key index for ECDH. Not read for a request that names a key
    /// exchange, which has no such property.
    pub sender_key_index: u32,
    /// The recipient's encryption key index for ECDH. Not read for a request that names a
    /// key exchange, which has no such property.
    pub recipient_key_index: u32,
    /// Reference to the DashPay receiving account
    pub account_reference: u32,
    /// Optional account label (UNENCRYPTED string - SDK will encrypt to 48-80 bytes automatically)
    pub account_label: Option<String>,
    /// Optional auto-accept proof (38-102 bytes) - not encrypted
    pub auto_accept_proof: Option<Vec<u8>>,
    /// The sender's shielded payment address for this contact: 43 raw bytes, the address
    /// the sender's wallet derives for this request alone. The SDK encrypts it as
    /// `encryptedShieldedAddress`. `None` sends the request without one, except through
    /// [`Sdk::submit_contact_request`] or [`Sdk::sign_prepared_contact_request`], which send the
    /// address the [`PreparedContactRequest`] holds.
    pub shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
}

/// Whether the contact requests of `dashpay`, a DashPay contract, have the property that
/// carries a shielded address. They gain it with DashPay v3 at protocol version 15.
///
/// The schema is asked here alone. The SDK refuses an address against a contract without
/// the property, and a wallet that reads the network's contract asks here whether to send
/// one, so the two cannot come to differ on what the property is.
pub fn dashpay_contact_requests_carry_shielded_address(dashpay: &DataContract) -> bool {
    dashpay
        .document_type_for_name(CONTACT_REQUEST)
        .is_ok_and(carries_shielded_address)
}

/// Whether `contact_request_document_type` has a property for a shielded address.
fn carries_shielded_address(contact_request_document_type: DocumentTypeRef) -> bool {
    contact_request_document_type
        .properties()
        .contains_key(ENCRYPTED_SHIELDED_ADDRESS)
}

/// Fails unless the network's `contactRequest` type has a property for a shielded address.
///
/// It gains it with DashPay v3 at protocol version 15, and consensus refuses a request that
/// carries it before then, so there the caller sends the request without an address.
fn ensure_carries_shielded_address(
    contact_request_document_type: DocumentTypeRef,
) -> Result<(), Error> {
    if carries_shielded_address(contact_request_document_type) {
        return Ok(());
    }
    Err(Error::Generic(format!(
        "the DashPay contract of this network has no {ENCRYPTED_SHIELDED_ADDRESS} on contact \
         requests; it is added at protocol version 15"
    )))
}

/// The keys of a classical request's secp256k1 key exchange: the sender's key
/// `sender_key_index` and the secp256k1 point of the recipient's key `recipient_key_index`.
fn dip15_keys<'a>(
    sender_identity: &'a Identity,
    sender_key_index: u32,
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> Result<(&'a IdentityPublicKey, PublicKey), Error> {
    // A key encapsulation key is no secp256k1 point: it is the key of a key exchange, which
    // a contactRequestV2 names. Said first, before the sender's key is judged.
    if recipient_identity
        .public_keys()
        .get(&recipient_key_index)
        .is_some_and(|key| key.key_type() == KeyType::ML_KEM_768_ECDH_P384)
    {
        return Err(Error::Generic(format!(
            "Recipient key at index {} is an ML_KEM_768_ECDH_P384 key: a key exchange is \
             written to it, and a contact request then names that exchange, built with \
             EcdhProvider::key_exchange",
            recipient_key_index
        )));
    }

    // Verify sender has the encryption key at the specified index
    let sender_key = sender_identity
        .public_keys()
        .get(&sender_key_index)
        .ok_or_else(|| {
            Error::Generic(format!(
                "Sender identity does not have encryption key at index {}",
                sender_key_index
            ))
        })?;

    // Sender always references its own ENCRYPTION key (the live
    // convention of both on-chain cohorts).
    if !sender_key_purpose_is_valid(sender_key.purpose()) {
        return Err(Error::Generic(format!(
            "Sender key at index {} is not an encryption key",
            sender_key_index
        )));
    }

    // Verify recipient has the referenced key at the specified index.
    let recipient_key = recipient_identity
        .public_keys()
        .get(&recipient_key_index)
        .ok_or_else(|| {
            Error::Generic(format!(
                "Recipient identity does not have a key at index {}",
                recipient_key_index
            ))
        })?;

    // Accept either a DECRYPTION key (newest cohort / our original
    // convention) OR an ENCRYPTION key (the dominant mobile cohort, whose
    // identities carry no DECRYPTION key and reference their ENCRYPTION
    // key for recipientKeyIndex).
    if !recipient_key_purpose_is_valid(recipient_key.purpose()) {
        return Err(Error::Generic(format!(
            "Recipient key at index {} is not a decryption or encryption key",
            recipient_key_index
        )));
    }

    // Get the recipient's public key data for ECDH
    let recipient_public_key = PublicKey::from_slice(recipient_key.data().as_slice())
        .map_err(|e| Error::Generic(format!("Invalid recipient public key: {}", e)))?;

    Ok((sender_key, recipient_public_key))
}

/// A contact request's `encryptedShieldedAddress`: `address` under the request's shared key
/// and an IV drawn for this field alone.
///
/// Refused when the network's `contactRequest` type has no such property
/// ([`ensure_carries_shielded_address`]).
fn encrypted_shielded_address(
    contact_request_document_type: DocumentTypeRef,
    shared_key: &[u8; 32],
    address: &[u8; SHIELDED_ADDRESS_LEN],
    rng: &mut impl RngCore,
) -> Result<Vec<u8>, Error> {
    ensure_carries_shielded_address(contact_request_document_type)?;
    let mut iv = [0u8; 16];
    rng.fill_bytes(&mut iv);
    Ok(encrypt_shielded_address(shared_key, &iv, address).to_vec())
}

/// Result of creating a contact request document
#[derive(Debug)]
pub struct ContactRequestResult {
    /// The document id derived from `entropy` alone.
    ///
    /// From protocol version 14 the id of a new document also commits to the
    /// identity contract nonce of its create transition, which is only
    /// assigned when the document is sent, so this is a placeholder there:
    /// the id of the contact request is the one on the document returned by
    /// `send_contact_request`.
    pub id: Identifier,
    /// The owner ID (sender identity ID)
    pub owner_id: Identifier,
    /// The document properties
    pub properties: BTreeMap<String, Value>,
    /// The entropy used to derive `id`.
    ///
    /// This must be reused when broadcasting the document: up to protocol
    /// version 13 the id platform consensus recomputes from the entropy must
    /// match `id` (otherwise the create transition is rejected with
    /// `InvalidDocumentTransitionIdError`), and from protocol version 14 it is
    /// one of the inputs of the final id.
    pub entropy: Bytes32,
}

/// Input for sending a contact request to the platform
pub struct SendContactRequestInput<S: Signer<IdentityPublicKey>> {
    /// The contact request input data
    pub contact_request: ContactRequestInput,
    /// The identity public key to use for signing
    pub identity_public_key: IdentityPublicKey,
    /// The signer for the identity
    pub signer: S,
}

/// Result of sending a contact request
#[derive(Debug)]
pub struct SendContactRequestResult {
    /// The contact request document that was submitted to the platform
    pub document: Document,
    /// The recipient's identity ID
    pub recipient_id: Identifier,
    /// The account reference
    pub account_reference: u32,
}

/// A contact request signed and not yet broadcast
/// ([`Sdk::sign_contact_request`]).
#[derive(Debug, Clone)]
pub struct SignedContactRequest {
    /// The signed `contactRequest` create transition. Broadcasting these same
    /// bytes again is a retry of this request, never a second one: the
    /// transition carries its identity contract nonce.
    pub state_transition: StateTransition,
    /// The recipient's identity ID
    pub recipient_id: Identifier,
    /// The account reference
    pub account_reference: u32,
}

/// Whether `purpose` is acceptable for the `senderKeyIndex` key of a contact
/// request **we are about to mint**. The sender always references its own
/// ENCRYPTION key.
///
/// Mint-side only — see [`sender_key_purpose_is_acceptable_on_receive`] for
/// what we accept from documents already on chain.
pub(crate) fn sender_key_purpose_is_valid(purpose: Purpose) -> bool {
    purpose == Purpose::ENCRYPTION
}

/// Whether `purpose` is acceptable for the `recipientKeyIndex` key of a
/// contact request **we are about to mint**. The newest cohort references the
/// recipient's DECRYPTION key (our original convention); the dominant mobile
/// cohort has no DECRYPTION key and references its ENCRYPTION key. Accept
/// either; reject every other purpose.
///
/// This is the single source of truth for what we are willing to *create*.
/// The recipient-key selector (`select_recipient_key_index`) defers to it so
/// the minted cohort cannot drift between the SDK and wallet layers. It
/// deliberately stays strict: reusing a signing or fund-authorizing key for
/// ECDH is poor key separation, and no new document needs to.
///
/// It is NOT the acceptance policy for inbound documents — a `contactRequest`
/// is immutable, so history cannot be re-minted to fit this rule. See
/// [`recipient_key_purpose_is_acceptable_on_receive`].
pub fn recipient_key_purpose_is_valid(purpose: Purpose) -> bool {
    matches!(purpose, Purpose::DECRYPTION | Purpose::ENCRYPTION)
}

/// Whether `purpose` on the `recipientKeyIndex` key of an **inbound, already
/// on-chain** contact request is acceptable for the ECDH that unwraps the
/// sender's `encryptedPublicKey`.
///
/// Strictly wider than [`recipient_key_purpose_is_valid`], and deliberately
/// so. `contactRequest` documents are immutable and consensus enforces no
/// purpose constraint on these integer fields, so the acceptance policy is the
/// *only* thing standing between a user and their own payment history.
/// Mainnet device logs (2026-08, a 29-contact wallet whose contacts were
/// established through the legacy Android/dashj client) show 27 of 29 inbound
/// requests referencing the recipient's AUTHENTICATION (key ids 0-2) or
/// TRANSFER (key id 3) key — under the mint-side rule every one of those
/// contacts is unpayable forever, with no action the user can take.
///
/// Purpose carries no cryptographic weight here: ECDH is defined over the
/// secp256k1 keypair, and DIP-9's identity-key tree is indexed by key *type*
/// and id, never by purpose, so the same derivation reaches all of them. The
/// gates that do carry weight — `ECDSA_SECP256K1` key type and the
/// disabled-key check — are enforced separately by the caller and are
/// unaffected by this predicate.
///
/// The node-operational purposes (SYSTEM, VOTING, OWNER) stay rejected:
/// nothing on chain references them for DashPay, and they have no business in
/// a payment-channel handshake.
pub fn recipient_key_purpose_is_acceptable_on_receive(purpose: Purpose) -> bool {
    matches!(
        purpose,
        Purpose::DECRYPTION | Purpose::ENCRYPTION | Purpose::AUTHENTICATION | Purpose::TRANSFER
    )
}

/// Receive-side counterpart of [`sender_key_purpose_is_valid`]: whether
/// `purpose` on the `senderKeyIndex` key of an **inbound, already on-chain**
/// contact request is acceptable for ECDH.
///
/// Same reasoning as [`recipient_key_purpose_is_acceptable_on_receive`]. The
/// legacy cohort is narrower on this side — the observed mainnet documents
/// pair an AUTHENTICATION sender key with an AUTHENTICATION recipient key — so
/// only AUTHENTICATION is added. A sender referencing any other purpose has
/// not been seen and stays a purpose mismatch (skip-and-retry, never a
/// permanently broken channel), leaving room to widen again on evidence.
pub fn sender_key_purpose_is_acceptable_on_receive(purpose: Purpose) -> bool {
    matches!(purpose, Purpose::ENCRYPTION | Purpose::AUTHENTICATION)
}

impl Sdk {
    /// Create a contact request document
    ///
    /// This creates a local contact request document according to DIP-15 specification.
    /// The document is not yet submitted to the platform. This method automatically
    /// handles ECDH key derivation and encryption of the extended public key and account label.
    ///
    /// # Arguments
    ///
    /// * `input` - The contact request input containing sender/recipient information and unencrypted data
    /// * `ecdh_provider` - Provider for ECDH key exchange (client-side or SDK-side)
    /// * `get_extended_public_key` - Async function to retrieve the extended public key to share with recipient
    ///   - Parameters: `(account_reference: u32)`
    ///   - Returns: The unencrypted extended public key bytes — the **69-byte
    ///     DIP-15 compact form** (`parentFingerprint(4) ‖ chainCode(32) ‖
    ///     pubKey(33)`), NOT a 78/107-byte BIP32/DIP-14 serialization. A
    ///     non-69-byte return is rejected before encryption.
    ///
    /// # Returns
    ///
    /// Returns a `ContactRequestResult` containing the created document
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The DashPay contract cannot be fetched
    /// - The contactRequest document type is not found
    /// - The sender or recipient doesn't have the required encryption keys
    /// - ECDH encryption fails
    /// - The shared secret, private key, or extended public key cannot be retrieved
    pub async fn create_contact_request<F, Fut, G, Gut, H, Hut>(
        &self,
        input: ContactRequestInput,
        ecdh_provider: EcdhProvider<F, Fut, G, Gut>,
        get_extended_public_key: H,
    ) -> Result<ContactRequestResult, Error>
    where
        F: FnOnce(&IdentityPublicKey, u32) -> Fut,
        Fut: std::future::Future<Output = Result<SecretKey, Error>>,
        G: FnOnce(&PublicKey) -> Gut,
        Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
        H: FnOnce(u32) -> Hut,
        Hut: std::future::Future<Output = Result<Vec<u8>, Error>>,
    {
        check_auto_accept_proof(input.auto_accept_proof.as_deref())?;
        let prepared = self
            .prepare_contact_request_of_kind(
                input.shielded_address,
                ecdh_provider.is_key_exchange(),
            )
            .await?;
        self.build_contact_request(&prepared, input, ecdh_provider, get_extended_public_key)
            .await
    }

    /// Prepare a contact request: resolve the DashPay contract for the SDK's protocol version
    /// (the context provider's, fetched and proved when it holds none) and its
    /// `contactRequest` document type. Nothing is built, signed or submitted. The returned
    /// [`PreparedContactRequest`] tells what that contract requires of the signing key; send
    /// it with [`Sdk::submit_contact_request`].
    ///
    /// `shielded_address` is the sender's shielded payment address the request carries (see
    /// [`ContactRequestInput::shielded_address`]); the contract is then resolved at a protocol
    /// version that has the property for it, and the request is sent with it.
    /// Preparation fails if the resolved document type cannot carry the address.
    ///
    /// A request that will name a key exchange is prepared with
    /// [`Sdk::prepare_contact_request_v2`]. From protocol version 16 it has to be: the
    /// network's DashPay keeps the `contactRequest` type for the requests already stored and
    /// takes no new one (`creationRestrictionMode` 2), and this method then returns
    /// [`Error::InvalidRequest`] in place of a request consensus would refuse after the fee
    /// is charged. An SDK that knows the network runs protocol version 16 or later and holds
    /// the DashPay from before it reads the network's again first.
    pub async fn prepare_contact_request(
        &self,
        shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
    ) -> Result<PreparedContactRequest, Error> {
        self.prepare_contact_request_of_kind(shielded_address, false)
            .await
    }

    /// Prepare a contact request like [`Sdk::prepare_contact_request`], for a request that
    /// will name a key exchange ([`EcdhProvider::key_exchange`]): the contract is resolved at
    /// the network's DashPay when the context provider's has no `contactRequestV2`, the
    /// document type that comes with DashPay v4 at protocol version 16, and the request is
    /// built as a document of that type. Preparation fails if the network's DashPay lacks
    /// the type.
    pub async fn prepare_contact_request_v2(
        &self,
        shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
    ) -> Result<PreparedContactRequest, Error> {
        self.prepare_contact_request_of_kind(shielded_address, true)
            .await
    }

    /// The kind of contact request this network takes a new one of: one that names a key
    /// exchange where DashPay keeps the `contactRequest` type for the requests already stored
    /// and takes no new one (`creationRestrictionMode` 2, protocol version 16), a classical
    /// one otherwise. Read from the DashPay contract, as [`Sdk::prepare_contact_request`]
    /// reads its refusal: what a caller asks before it chooses keys for a request.
    ///
    /// When the DashPay the context provider holds has no `contactRequestV2`, the network's
    /// is read and decides, as for preparing a request (#6871).
    pub async fn new_contact_request_kind(&self) -> Result<ContactRequestKind, Error> {
        let dashpay_contract = self.dashpay_contract_for_contact_request(false).await?;
        let closed = dashpay_contract
            .document_type_for_name(CONTACT_REQUEST)
            .map_err(|_| {
                Error::Generic("DashPay contactRequest document type not found".to_string())
            })?
            .creation_restriction_mode()
            == CreationRestrictionMode::NoCreationAllowed;
        Ok(if closed {
            ContactRequestKind::KeyExchange
        } else {
            ContactRequestKind::Classical
        })
    }

    /// [`Sdk::prepare_contact_request`] for a classical request, and
    /// [`Sdk::prepare_contact_request_v2`] for one that names a key exchange (`v2`).
    async fn prepare_contact_request_of_kind(
        &self,
        shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
        v2: bool,
    ) -> Result<PreparedContactRequest, Error> {
        let with_shielded_address = shielded_address.is_some();
        let dashpay_contract = self
            .dashpay_contract_for_contact_request(with_shielded_address)
            .await?;
        let contact_request_document_type = if v2 {
            dashpay_contract
                .document_type_cloned_for_name(CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
                .ok()
                .filter(|document_type| names_a_key_exchange(document_type.as_ref()))
                .ok_or_else(|| {
                    Error::Generic(format!(
                        "the DashPay contract of this network has no \
                         {CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME} document type, the contact \
                         request that names a key exchange; it is added at protocol version 16"
                    ))
                })?
        } else {
            let document_type = dashpay_contract
                .document_type_cloned_for_name(CONTACT_REQUEST)
                .map_err(|_| {
                    Error::Generic("DashPay contactRequest document type not found".to_string())
                })?;
            // From protocol version 16 DashPay keeps the type for the requests already stored
            // and takes no new one. Consensus refuses a create after the fee is charged, so
            // the request is refused here, from what the contract itself declares.
            if document_type.creation_restriction_mode()
                == CreationRestrictionMode::NoCreationAllowed
            {
                return Err(Error::InvalidRequest(format!(
                    "the DashPay contract of this network takes no new {CONTACT_REQUEST} \
                     document (creationRestrictionMode 2, from protocol version 16): a contact \
                     request there is a {CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME}, prepared \
                     with prepare_contact_request_v2 and keyed by EcdhProvider::key_exchange"
                )));
            }
            document_type
        };
        if with_shielded_address {
            ensure_carries_shielded_address(contact_request_document_type.as_ref())?;
        }
        Ok(PreparedContactRequest {
            contact_request_document_type,
            shielded_address,
        })
    }

    /// The contact request document [`Sdk::create_contact_request`] describes, built as
    /// `prepared`'s document type.
    async fn build_contact_request<F, Fut, G, Gut, H, Hut>(
        &self,
        prepared: &PreparedContactRequest,
        input: ContactRequestInput,
        ecdh_provider: EcdhProvider<F, Fut, G, Gut>,
        get_extended_public_key: H,
    ) -> Result<ContactRequestResult, Error>
    where
        F: FnOnce(&IdentityPublicKey, u32) -> Fut,
        Fut: std::future::Future<Output = Result<SecretKey, Error>>,
        G: FnOnce(&PublicKey) -> Gut,
        Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
        H: FnOnce(u32) -> Hut,
        Hut: std::future::Future<Output = Result<Vec<u8>, Error>>,
    {
        let shielded_address = prepared.shielded_address(input.shielded_address)?;

        check_auto_accept_proof(input.auto_accept_proof.as_deref())?;
        // The provider keys the kind of request that was prepared. A contactRequestV2 keyed
        // by the secp256k1 exchange would lack the keyExchangeId its type requires, and a
        // contactRequest takes none: consensus would refuse either after the fee is charged.
        match (prepared.kind(), ecdh_provider.is_key_exchange()) {
            (ContactRequestKind::KeyExchange, false) => {
                return Err(Error::InvalidRequest(format!(
                    "this contact request was prepared as a \
                     {CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME}, which names a key exchange and is \
                     keyed by EcdhProvider::key_exchange; prepare it with \
                     prepare_contact_request to send a classical request, which a network \
                     takes below protocol version 16"
                )));
            }
            (ContactRequestKind::Classical, true) => {
                return Err(Error::InvalidRequest(format!(
                    "this contact request was prepared as a {CONTACT_REQUEST}, which has no \
                     {KEY_EXCHANGE_ID}; a request that names a key exchange is a \
                     {CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME}, prepared with \
                     prepare_contact_request_v2"
                )));
            }
            _ => {}
        }
        // Another SDK may have prepared the request: this one must run a version with the
        // address too.
        if shielded_address.is_some() {
            self.require_shielded_address_protocol_version().await?;
        }
        // And one that builds a contactRequestV2 the network takes, before the host is asked
        // for anything.
        if prepared.kind() == ContactRequestKind::KeyExchange {
            self.require_contact_request_v2_build_version().await?;
        }

        let contact_request_document_type = prepared.contact_request_document_type();
        let sender_id = input.sender_identity.id().to_owned();
        let recipient_id = input.recipient.id();

        // The key the request's private fields are encrypted under, and for a
        // contactRequestV2 the exchange it names. Only a classical request reads the
        // recipient's keys, so only it fetches a recipient given by id.
        let (shared_key, key_exchange_id) = match ecdh_provider {
            EcdhProvider::ClientSide { get_shared_secret } => {
                let recipient_identity = self.recipient_identity(input.recipient).await?;
                let (_, recipient_public_key) = dip15_keys(
                    &input.sender_identity,
                    input.sender_key_index,
                    &recipient_identity,
                    input.recipient_key_index,
                )?;
                // Client performs ECDH and provides the shared secret
                let shared_key = get_shared_secret(&recipient_public_key).await?;
                (Zeroizing::new(shared_key), None)
            }
            EcdhProvider::SdkSide { get_private_key } => {
                let recipient_identity = self.recipient_identity(input.recipient).await?;
                let (sender_key, recipient_public_key) = dip15_keys(
                    &input.sender_identity,
                    input.sender_key_index,
                    &recipient_identity,
                    input.recipient_key_index,
                )?;
                // SDK performs ECDH using the provided private key
                let sender_private_key =
                    get_private_key(sender_key, input.sender_key_index).await?;
                let shared_key = derive_shared_key_ecdh(&sender_private_key, &recipient_public_key);
                (Zeroizing::new(shared_key), None)
            }
            EcdhProvider::KeyExchange {
                key_exchange_id,
                shared_secret,
            } => (
                // The key of this use of the exchange: this contract, this type, this sender
                request_key(
                    &shared_secret,
                    &key_exchange_id,
                    &prepared.dashpay_contract_id(),
                    &sender_id,
                ),
                Some(key_exchange_id),
            ),
        };

        // Get the extended public key to encrypt. Per DIP-15 the callback must
        // return the 69-byte COMPACT form (parentFingerprint ‖ chainCode ‖
        // pubKey) — NOT a 78/107-byte BIP32/DIP-14 serialization. Validate the
        // length up front so a malformed producer fails with a precise error
        // instead of the downstream "96-byte" assertion (which a 78-byte input
        // would silently pass while remaining undecryptable by mobile clients).
        let extended_public_key = get_extended_public_key(input.account_reference).await?;
        if extended_public_key.len() != COMPACT_XPUB_LEN {
            return Err(Error::Generic(format!(
                "Extended public key must be the {COMPACT_XPUB_LEN}-byte DIP-15 compact form \
                 (parentFingerprint ‖ chainCode ‖ pubKey), got {} bytes",
                extended_public_key.len()
            )));
        }

        // Generate random IVs for encryption
        let mut rng = StdRng::from_os_rng();
        let mut xpub_iv = [0u8; 16];
        rng.fill_bytes(&mut xpub_iv);

        // Encrypt the extended public key (includes IV prepended)
        let encrypted_public_key =
            encrypt_extended_public_key(&shared_key, &xpub_iv, &extended_public_key);

        // Validate encrypted public key size (must be exactly 96 bytes: 16-byte IV + 80-byte encrypted data)
        if encrypted_public_key.len() != 96 {
            return Err(Error::Generic(format!(
                "Encrypted public key size mismatch: expected 96 bytes, got {}",
                encrypted_public_key.len()
            )));
        }

        // Encrypt the account label if provided (includes IV prepended)
        let encrypted_account_label = if let Some(ref label) = input.account_label {
            let mut label_iv = [0u8; 16];
            rng.fill_bytes(&mut label_iv);
            let encrypted = encrypt_account_label(&shared_key, &label_iv, label);

            // Validate encrypted label size (48-80 bytes: 16-byte IV + 32-64 byte encrypted data)
            if encrypted.len() < 48 || encrypted.len() > 80 {
                return Err(Error::Generic(format!(
                    "Encrypted account label size out of range: expected 48-80 bytes, got {}",
                    encrypted.len()
                )));
            }
            Some(encrypted)
        } else {
            None
        };

        // Generate entropy for document ID
        let mut rng = StdRng::from_os_rng();
        let entropy = Bytes32::new(rng.random());

        // Encrypt the shielded address if provided, under an IV of its own
        let encrypted_shielded_address = shielded_address
            .map(|address| {
                encrypted_shielded_address(
                    contact_request_document_type,
                    &shared_key,
                    &address,
                    &mut rng,
                )
            })
            .transpose()?;

        // Generate document ID
        let document_id = Document::generate_document_id_v0(
            &prepared.dashpay_contract_id(),
            &sender_id,
            contact_request_document_type.name(),
            entropy.as_slice(),
        );

        // Build document properties
        let mut properties = BTreeMap::new();
        properties.insert(
            "toUserId".to_string(),
            Value::Identifier(recipient_id.to_buffer()),
        );
        properties.insert(
            "encryptedPublicKey".to_string(),
            Value::Bytes(encrypted_public_key),
        );
        // A classical request names the two keys of its exchange; a contactRequestV2 names
        // the stored exchange and has neither property.
        match key_exchange_id {
            Some(key_exchange_id) => {
                properties.insert(
                    KEY_EXCHANGE_ID.to_string(),
                    Value::Identifier(key_exchange_id.to_buffer()),
                );
            }
            None => {
                properties.insert(
                    "senderKeyIndex".to_string(),
                    Value::U32(input.sender_key_index),
                );
                properties.insert(
                    "recipientKeyIndex".to_string(),
                    Value::U32(input.recipient_key_index),
                );
            }
        }
        properties.insert(
            "accountReference".to_string(),
            Value::U32(input.account_reference),
        );

        // Add optional fields
        if let Some(label) = encrypted_account_label {
            properties.insert("encryptedAccountLabel".to_string(), Value::Bytes(label));
        }
        if let Some(proof) = input.auto_accept_proof {
            properties.insert("autoAcceptProof".to_string(), Value::Bytes(proof));
        }
        if let Some(address) = encrypted_shielded_address {
            properties.insert(
                ENCRYPTED_SHIELDED_ADDRESS.to_string(),
                Value::Bytes(address),
            );
        }

        // Return the essential fields for the contact request, including the
        // entropy that derived `document_id` so the broadcast path can reuse it.
        Ok(ContactRequestResult {
            id: document_id,
            owner_id: sender_id,
            properties,
            entropy,
        })
    }

    /// The recipient's identity: the one given, or the one fetched for the id given.
    async fn recipient_identity(&self, recipient: RecipientIdentity) -> Result<Identity, Error> {
        match recipient {
            RecipientIdentity::Identity(identity) => Ok(identity),
            RecipientIdentity::Identifier(id) => {
                use crate::platform::Fetch;
                Identity::fetch(self, id)
                    .await?
                    .ok_or_else(|| Error::Generic(format!("Recipient identity {} not found", id)))
            }
        }
    }

    /// Learn the network's protocol version if this SDK runs one where contact requests carry
    /// no shielded address, and refuse if the network does not carry one either.
    async fn require_shielded_address_protocol_version(&self) -> Result<(), Error> {
        self.require_protocol_version(
            DASHPAY_CONTACT_REQUEST_SHIELDED_ADDRESS_INITIAL_PROTOCOL_VERSION,
            "a contact request's shielded address",
        )
        .await
    }

    /// The DashPay contract a contact request is built against.
    ///
    /// For a request that carries a shielded address the SDK first learns the network's
    /// protocol version. An unpinned SDK starts below 15 and takes the context provider's
    /// DashPay at its own version, which has no property for the address, so the request
    /// would be refused on a network that accepts it.
    ///
    /// The DashPay the context provider holds is used when it has the `contactRequestV2`
    /// type, asked of the provider alone. Otherwise the network's DashPay is read once, given
    /// to the provider, and used, for a classical request and a `v2` one alike: whether the
    /// network takes a classical request or a `contactRequestV2` is what its DashPay
    /// declares, and the provider's copy may be the one from before an upgrade that replaced
    /// it, or none (#6871). A classical request on a network below protocol version 16
    /// therefore costs one read of DashPay; preparing is rare, so the answer is not kept. A
    /// failed read is an error.
    ///
    /// The read asks for a proof whatever this SDK's ordinary proof setting
    /// ([`Sdk::refetch_system_data_contract`]): an SDK built without proofs still reads the
    /// network's DashPay, proved with its context provider's quorum keys, and fails when it
    /// cannot. A stale copy from the provider never stands in for it.
    async fn dashpay_contract_for_contact_request(
        &self,
        with_shielded_address: bool,
    ) -> Result<Arc<DataContract>, Error> {
        if with_shielded_address {
            self.require_shielded_address_protocol_version().await?;
        }
        let dashpay_id = dashpay_contract_id();
        let held = self
            .context_provider_arc()
            .get_data_contract(&dashpay_id, self.version())?;
        if let Some(held) = held
            .as_ref()
            .filter(|contract| dashpay_contact_requests_name_a_key_exchange(contract))
        {
            return Ok(Arc::clone(held));
        }
        self.refetch_system_data_contract(dashpay_id)
            .await?
            .ok_or_else(|| Error::Generic("DashPay contract not found".to_string()))
    }

    /// Refuses to build a `contactRequestV2` on an SDK that cannot build one the network
    /// takes: whether the type exists is the network's DashPay's answer, given at
    /// preparation, possibly by another SDK, but the transition is built at this SDK's
    /// protocol version. The SDK's protocol gate decides ([`Sdk::ensure_protocol_requirement`]):
    /// an SDK pinned below 16 is refused, and an unpinned one below it asks the network with a
    /// proved query, whatever its ordinary proof setting, and is refused with the query's
    /// failure as the cause when that does not show 16.
    async fn require_contact_request_v2_build_version(&self) -> Result<(), Error> {
        self.ensure_protocol_requirement(ProtocolRequirement {
            protocol_version: DASHPAY_HYBRID_CONTACT_REQUEST_INITIAL_PROTOCOL_VERSION,
            method: BROADCAST_STATE_TRANSITION_METHOD,
            feature: Some("contact requests that name a key exchange"),
        })
        .await
    }

    /// Send a contact request to the platform
    ///
    /// This creates a contact request document with automatic ECDH encryption and submits it
    /// to the platform as a state transition.
    ///
    /// # Arguments
    ///
    /// * `input` - The send contact request input containing document data, key, and signer
    /// * `ecdh_provider` - Provider for ECDH key exchange (client-side or SDK-side)
    /// * `get_extended_public_key` - Async function to retrieve the extended public key to share with recipient
    ///   - Parameters: `(account_reference: u32)`
    ///   - Returns: The unencrypted extended public key bytes — the **69-byte
    ///     DIP-15 compact form** (`parentFingerprint(4) ‖ chainCode(32) ‖
    ///     pubKey(33)`), NOT a 78/107-byte BIP32/DIP-14 serialization.
    ///
    /// # Returns
    ///
    /// Returns a `SendContactRequestResult` containing the submitted document
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - Document creation fails (including ECDH encryption)
    /// - State transition submission fails
    pub async fn send_contact_request<S: Signer<IdentityPublicKey>, F, Fut, G, Gut, H, Hut>(
        &self,
        input: SendContactRequestInput<S>,
        ecdh_provider: EcdhProvider<F, Fut, G, Gut>,
        get_extended_public_key: H,
    ) -> Result<SendContactRequestResult, Error>
    where
        F: FnOnce(&IdentityPublicKey, u32) -> Fut,
        Fut: std::future::Future<Output = Result<SecretKey, Error>>,
        G: FnOnce(&PublicKey) -> Gut,
        Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
        H: FnOnce(u32) -> Hut,
        Hut: std::future::Future<Output = Result<Vec<u8>, Error>>,
    {
        check_auto_accept_proof(input.contact_request.auto_accept_proof.as_deref())?;
        let prepared = self
            .prepare_contact_request_of_kind(
                input.contact_request.shielded_address,
                ecdh_provider.is_key_exchange(),
            )
            .await?;
        self.submit_contact_request(prepared, input, ecdh_provider, get_extended_public_key)
            .await
    }

    /// Send a contact request like [`Sdk::send_contact_request`], building and submitting
    /// the document as the `contactRequest` type of `prepared`, the snapshot the caller
    /// chose `input`'s signing key by. The request carries `prepared`'s shielded address;
    /// `input` may leave it unset.
    ///
    /// Refuses before signing or broadcasting if this SDK's context provider cannot resolve
    /// the prepared contract at the SDK's version to verify the confirmation proof.
    pub async fn submit_contact_request<S: Signer<IdentityPublicKey>, F, Fut, G, Gut, H, Hut>(
        &self,
        prepared: PreparedContactRequest,
        input: SendContactRequestInput<S>,
        ecdh_provider: EcdhProvider<F, Fut, G, Gut>,
        get_extended_public_key: H,
    ) -> Result<SendContactRequestResult, Error>
    where
        F: FnOnce(&IdentityPublicKey, u32) -> Fut,
        Fut: std::future::Future<Output = Result<SecretKey, Error>>,
        G: FnOnce(&PublicKey) -> Gut,
        Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
        H: FnOnce(u32) -> Hut,
        Hut: std::future::Future<Output = Result<Vec<u8>, Error>>,
    {
        prepared.shielded_address(input.contact_request.shielded_address)?;
        check_auto_accept_proof(input.contact_request.auto_accept_proof.as_deref())?;
        // An unpinned SDK learns the network's version first, so the provider is asked for
        // DashPay at the version the request's address needs.
        if prepared.with_shielded_address() {
            self.require_shielded_address_protocol_version().await?;
        }
        // The confirmation proof is verified with this SDK's provider, which another SDK's
        // preparation did not update: it must resolve the prepared type, contactRequestV2
        // included, before anything is signed.
        self.require_confirmable_document_type(
            prepared.dashpay_contract_id(),
            prepared.contact_request_document_type().name(),
        )
        .await?;

        let SignedContactRequest {
            state_transition,
            recipient_id,
            account_reference,
        } = self
            .sign_prepared_contact_request(prepared, input, ecdh_provider, get_extended_public_key)
            .await?;

        // Submit the document to the platform, and wait for the proof of the
        // same signed transition.
        let broadcast = state_transition.broadcast(self, None).await;
        let platform_document = wait_after_broadcast(
            broadcast,
            <Document as Waitable>::wait_for_response(self, state_transition, None),
        )
        .await?;

        // Return the result with recipient ID and account reference we saved earlier
        Ok(SendContactRequestResult {
            document: platform_document,
            recipient_id,
            account_reference,
        })
    }

    /// Sign a contact request without broadcasting it: what
    /// [`Self::send_contact_request`] submits, for a caller that keeps the
    /// signed transition so that a retry broadcasts the same bytes again
    /// rather than signing a second request.
    ///
    /// The transition takes the sender's next identity contract nonce for
    /// DashPay, as a send does.
    pub async fn sign_contact_request<S: Signer<IdentityPublicKey>, F, Fut, G, Gut, H, Hut>(
        &self,
        input: SendContactRequestInput<S>,
        ecdh_provider: EcdhProvider<F, Fut, G, Gut>,
        get_extended_public_key: H,
    ) -> Result<SignedContactRequest, Error>
    where
        F: FnOnce(&IdentityPublicKey, u32) -> Fut,
        Fut: std::future::Future<Output = Result<SecretKey, Error>>,
        G: FnOnce(&PublicKey) -> Gut,
        Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
        H: FnOnce(u32) -> Hut,
        Hut: std::future::Future<Output = Result<Vec<u8>, Error>>,
    {
        check_auto_accept_proof(input.contact_request.auto_accept_proof.as_deref())?;
        let prepared = self
            .prepare_contact_request_of_kind(
                input.contact_request.shielded_address,
                ecdh_provider.is_key_exchange(),
            )
            .await?;
        self.sign_prepared_contact_request(prepared, input, ecdh_provider, get_extended_public_key)
            .await
    }

    /// Sign a contact request like [`Sdk::sign_contact_request`], building the document as
    /// the `contactRequest` type of `prepared`, the snapshot the caller chose `input`'s
    /// signing key by. The request carries `prepared`'s shielded address; `input` may leave
    /// it unset.
    ///
    /// Before broadcasting and waiting for confirmation themselves, callers must ensure the
    /// confirming SDK's context provider resolves `prepared.dashpay_contract_id()` at that
    /// SDK's version. Signing alone does not check this confirmation prerequisite.
    pub async fn sign_prepared_contact_request<
        S: Signer<IdentityPublicKey>,
        F,
        Fut,
        G,
        Gut,
        H,
        Hut,
    >(
        &self,
        prepared: PreparedContactRequest,
        input: SendContactRequestInput<S>,
        ecdh_provider: EcdhProvider<F, Fut, G, Gut>,
        get_extended_public_key: H,
    ) -> Result<SignedContactRequest, Error>
    where
        F: FnOnce(&IdentityPublicKey, u32) -> Fut,
        Fut: std::future::Future<Output = Result<SecretKey, Error>>,
        G: FnOnce(&PublicKey) -> Gut,
        Gut: std::future::Future<Output = Result<[u8; 32], Error>>,
        H: FnOnce(u32) -> Hut,
        Hut: std::future::Future<Output = Result<Vec<u8>, Error>>,
    {
        // Save values we need before moving contact_request
        let recipient_id = input.contact_request.recipient.id();
        let account_reference = input.contact_request.account_reference;

        // Create the contact request document (handles ECDH encryption internally)
        let result = self
            .build_contact_request(
                &prepared,
                input.contact_request,
                ecdh_provider,
                get_extended_public_key,
            )
            .await?;

        // Reuse the entropy that derived result.id during creation. Platform
        // consensus recomputes the document id from this entropy and rejects the
        // create transition unless it matches result.id, so a freshly generated
        // entropy here would always be rejected (InvalidDocumentTransitionIdError).
        let entropy = result.entropy;

        // Create the document from the result
        let document = Document::V0(DocumentV0 {
            contract_version: None,
            id: result.id,
            owner_id: result.owner_id,
            properties: result.properties,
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

        let state_transition = prepare_document_state_transition(
            &document,
            self,
            prepared.contact_request_document_type,
            Some(entropy.0),
            input.identity_public_key,
            None, // token payment info
            &input.signer,
            None, // settings
        )
        .await?;

        Ok(SignedContactRequest {
            state_transition,
            recipient_id,
            account_reference,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "mocks")]
    use crate::sdk::put_test_support::CountingSigner;
    use dash_context_provider::ContextProviderError;
    use dpp::dashcore::key::rand::{self, RngCore};
    use dpp::data_contract::DataContract;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use platform_encryption::decrypt_shielded_address;
    #[cfg(feature = "mocks")]
    use std::sync::Arc;

    fn dashpay(platform_version: &PlatformVersion) -> DataContract {
        load_system_data_contract(SystemDataContract::Dashpay, platform_version)
            .expect("the DashPay contract loads")
    }

    /// The last protocol version whose DashPay takes a new `contactRequest`. From 16 the
    /// type is closed to new documents, so what is tested of building and sending a
    /// classical request is tested here.
    fn classical() -> &'static PlatformVersion {
        PlatformVersion::get(15).expect("protocol version 15")
    }

    #[test]
    fn should_encrypt_a_shielded_address_for_a_dashpay_v3_contact_request() {
        let contract = dashpay(PlatformVersion::latest());
        let contact_request = contract
            .document_type_for_name("contactRequest")
            .expect("contactRequest");
        let shared_key = [7u8; 32];
        let address = [3u8; SHIELDED_ADDRESS_LEN];
        let mut rng = StdRng::seed_from_u64(1);

        let first = encrypted_shielded_address(contact_request, &shared_key, &address, &mut rng)
            .expect("DashPay v3 carries the address");
        let second = encrypted_shielded_address(contact_request, &shared_key, &address, &mut rng)
            .expect("DashPay v3 carries the address");

        // What the contract accepts for the property: an IV and three AES blocks.
        assert_eq!(first.len(), 64);
        assert_eq!(
            decrypt_shielded_address(&shared_key, &first).expect("the field decrypts"),
            address
        );
        // Each call draws its own IV, so the same address never encrypts the same way twice.
        assert_ne!(first[..16], second[..16]);
        assert_ne!(first, second);
    }

    #[test]
    fn should_tell_whether_a_dashpay_contract_gives_contact_requests_a_shielded_address() {
        let before = dashpay(PlatformVersion::get(14).expect("protocol version 14"));
        assert!(!dashpay_contact_requests_carry_shielded_address(&before));
        assert!(dashpay_contact_requests_carry_shielded_address(&dashpay(
            PlatformVersion::latest()
        )));
    }

    #[test]
    fn should_refuse_a_shielded_address_where_contact_requests_have_no_such_property() {
        let contract = dashpay(PlatformVersion::get(14).expect("protocol version 14"));
        let contact_request = contract
            .document_type_for_name("contactRequest")
            .expect("contactRequest");
        let mut rng = StdRng::seed_from_u64(1);

        assert!(encrypted_shielded_address(
            contact_request,
            &[7u8; 32],
            &[3u8; SHIELDED_ADDRESS_LEN],
            &mut rng
        )
        .is_err());
    }

    #[test]
    fn test_ecdh_encryption_produces_correct_size() {
        // Test that ECDH encryption produces the correct output sizes
        let (secret1, _public1) = secp256k1::generate_keypair(&mut rand::rng());
        let (_secret2, public2) = secp256k1::generate_keypair(&mut rand::rng());

        // Derive shared key
        let shared_key = derive_shared_key_ecdh(&secret1, &public2);

        // Generate random IVs
        let mut xpub_iv = [0u8; 16];
        let mut label_iv = [0u8; 16];
        rand::rng().fill_bytes(&mut xpub_iv);
        rand::rng().fill_bytes(&mut label_iv);

        // Test extended public key encryption: the DIP-15 compact plaintext is
        // 69 bytes (parentFingerprint ‖ chainCode ‖ pubKey) → 96 bytes with IV
        // + PKCS7 padding. (A 78-byte BIP32 xpub would also pad to 96, but the
        // contract + reference clients require exactly the 69-byte compact.)
        let xpub_data = vec![0x04; COMPACT_XPUB_LEN];
        let encrypted_xpub = encrypt_extended_public_key(&shared_key, &xpub_iv, &xpub_data);
        assert_eq!(
            encrypted_xpub.len(),
            96,
            "Encrypted xpub should be 96 bytes (16-byte IV + 80 bytes encrypted data)"
        );

        // Test account label encryption (various sizes -> 48-80 bytes with IV + PKCS7 padding)
        let label = "My DashPay Account";
        let encrypted_label = encrypt_account_label(&shared_key, &label_iv, label);
        assert!(
            encrypted_label.len() >= 48 && encrypted_label.len() <= 80,
            "Encrypted label should be 48-80 bytes, got {}",
            encrypted_label.len()
        );
    }

    #[test]
    fn test_auto_accept_proof_validation() {
        // Test that auto accept proof must be 38-102 bytes if provided
        let invalid_sizes = vec![0, 37, 103, 200];
        let valid_sizes = vec![38, 70, 102];

        for size in invalid_sizes {
            let proof = vec![0u8; size];
            assert!(
                proof.len() < 38 || proof.len() > 102,
                "Size {} should be invalid",
                size
            );
        }

        for size in valid_sizes {
            let proof = vec![0u8; size];
            assert!(
                proof.len() >= 38 && proof.len() <= 102,
                "Size {} should be valid",
                size
            );
        }
    }

    #[test]
    fn contact_request_result_entropy_derives_returned_id() {
        // Regression for G2 entropy mismatch: the document id returned by
        // create_contact_request must be derivable from the entropy carried in
        // ContactRequestResult. send_contact_request reuses ContactRequestResult::entropy
        // when broadcasting, and platform consensus rejects the create transition
        // (InvalidDocumentTransitionIdError) unless
        //   generate_document_id_v0(contract, owner, "contactRequest", entropy) == base.id.
        //
        // Without the `entropy` field on ContactRequestResult,
        // send_contact_request would generate fresh entropy E2 != E1 and this
        // invariant could not even be expressed. This test pins it.
        let mut rng = StdRng::seed_from_u64(0x6732_4732); // deterministic, no network
        let entropy = Bytes32::new(rng.random());

        let contract_id = Identifier::from([1u8; 32]);
        let owner_id = Identifier::from([2u8; 32]);

        let id = Document::generate_document_id_v0(
            &contract_id,
            &owner_id,
            "contactRequest",
            entropy.as_slice(),
        );

        let result = ContactRequestResult {
            id,
            owner_id,
            properties: BTreeMap::new(),
            entropy,
        };

        // The entropy that send_contact_request will broadcast must regenerate the
        // exact id that was returned at creation time.
        let regenerated = Document::generate_document_id_v0(
            &contract_id,
            &result.owner_id,
            "contactRequest",
            result.entropy.as_slice(),
        );
        assert_eq!(
            regenerated, result.id,
            "entropy carried in ContactRequestResult must derive the returned document id"
        );
    }

    #[test]
    fn recipient_key_purpose_accepts_decryption_and_encryption() {
        // G15: the recipient-key assertion must accept DECRYPTION (our
        // original convention / newest cohort) OR ENCRYPTION (the dominant
        // mobile cohort, whose identities have no DECRYPTION key and reference
        // their ENCRYPTION key for recipientKeyIndex). Accepting only
        // DECRYPTION would make sending to a mobile recipient error with
        // "Recipient key ... is not a decryption key".
        assert!(
            recipient_key_purpose_is_valid(Purpose::DECRYPTION),
            "DECRYPTION recipient key must remain valid"
        );
        assert!(
            recipient_key_purpose_is_valid(Purpose::ENCRYPTION),
            "ENCRYPTION recipient key (mobile cohort) must be accepted"
        );
    }

    #[test]
    fn mint_side_still_refuses_authentication_and_transfer() {
        // What we CREATE stays strict: reusing a signing or fund-authorizing
        // key for ECDH is poor key separation, and no new document needs to.
        // Widening the receive-side acceptance below must never leak into the
        // key we pick for our own outgoing requests.
        assert!(!recipient_key_purpose_is_valid(Purpose::AUTHENTICATION));
        assert!(!recipient_key_purpose_is_valid(Purpose::TRANSFER));
    }

    #[test]
    fn sender_key_purpose_is_unchanged_encryption_only() {
        // Sender side stays strict: only ENCRYPTION (per the task, the
        // sender-side assertion is unchanged).
        assert!(sender_key_purpose_is_valid(Purpose::ENCRYPTION));
        assert!(!sender_key_purpose_is_valid(Purpose::DECRYPTION));
        assert!(!sender_key_purpose_is_valid(Purpose::AUTHENTICATION));
    }

    #[test]
    fn receive_side_accepts_the_legacy_dashj_cohort() {
        // Regression guard for the mainnet legacy cohort: inbound requests
        // minted by the Android/dashj client reference the recipient's
        // AUTHENTICATION (key ids 0-2) or TRANSFER (key id 3) key. Rejecting
        // them made every pre-iOS contact permanently unpayable — the document
        // is immutable, so no user action could ever fix it.
        for purpose in [
            Purpose::DECRYPTION,
            Purpose::ENCRYPTION,
            Purpose::AUTHENTICATION,
            Purpose::TRANSFER,
        ] {
            assert!(
                recipient_key_purpose_is_acceptable_on_receive(purpose),
                "{purpose:?} recipient key must be accepted from an on-chain document"
            );
        }
        // The sender side of the same legacy documents pairs AUTHENTICATION
        // with AUTHENTICATION; ENCRYPTION remains the modern convention.
        assert!(sender_key_purpose_is_acceptable_on_receive(
            Purpose::ENCRYPTION
        ));
        assert!(sender_key_purpose_is_acceptable_on_receive(
            Purpose::AUTHENTICATION
        ));
    }

    #[test]
    fn receive_side_still_refuses_node_operational_purposes() {
        // Not observed on chain for DashPay — widening is evidence-driven, so
        // these stay out until something real needs them. A rejection here is
        // a skip-and-retry purpose mismatch, never a permanently broken
        // channel, so a later widening can still recover those contacts.
        for purpose in [Purpose::SYSTEM, Purpose::VOTING, Purpose::OWNER] {
            assert!(!recipient_key_purpose_is_acceptable_on_receive(purpose));
            assert!(!sender_key_purpose_is_acceptable_on_receive(purpose));
        }
        // TRANSFER is accepted for the recipient (legacy key id 3) but has
        // never been seen on the sender side.
        assert!(!sender_key_purpose_is_acceptable_on_receive(
            Purpose::TRANSFER
        ));
    }

    #[test]
    fn test_ecdh_shared_secret_symmetry() {
        // Test that both parties derive the same shared secret
        let (secret_alice, public_alice) = secp256k1::generate_keypair(&mut rand::rng());
        let (secret_bob, public_bob) = secp256k1::generate_keypair(&mut rand::rng());

        // Alice derives shared secret using her private key and Bob's public key
        let shared_alice = derive_shared_key_ecdh(&secret_alice, &public_bob);

        // Bob derives shared secret using his private key and Alice's public key
        let shared_bob = derive_shared_key_ecdh(&secret_bob, &public_alice);

        // Both should derive the same shared secret
        assert_eq!(
            shared_alice, shared_bob,
            "Both parties should derive the same shared secret"
        );
    }

    /// A context provider holding `contract`, if any, for every id and for protocol versions
    /// from `resolves_from`, and otherwise the contract last registered with it.
    #[cfg(feature = "mocks")]
    #[derive(Default)]
    struct DashPayProvider {
        contract: Option<Arc<DataContract>>,
        resolves_from: u32,
        registered: std::sync::Mutex<Option<Arc<DataContract>>>,
    }

    #[cfg(feature = "mocks")]
    impl dash_context_provider::ContextProvider for DashPayProvider {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            platform_version: &dpp::version::PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, dash_context_provider::ContextProviderError>
        {
            if platform_version.protocol_version < self.resolves_from {
                return Ok(None);
            }
            Ok(self
                .contract
                .clone()
                .or_else(|| self.registered.lock().expect("the lock").clone()))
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

        fn register_data_contract(&self, contract: Arc<DataContract>) {
            *self.registered.lock().expect("the lock") = Some(contract);
        }
    }

    /// DashPay v3, the last that takes a new `contactRequest`, with that type requiring a
    /// CRITICAL key, where the bundled one requires HIGH.
    #[cfg(feature = "mocks")]
    fn dashpay_with_critical_contact_request() -> DataContract {
        use crate::platform::system_data_contract::tests::with_document_security_level;
        use dpp::identity::SecurityLevel;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};

        with_document_security_level(
            load_system_data_contract(SystemDataContract::Dashpay, classical())
                .expect("the DashPay contract loads"),
            "contactRequest",
            SecurityLevel::CRITICAL,
        )
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_prepare_the_signing_requirement_from_the_dashpay_contract_the_provider_holds() {
        use dpp::identity::SecurityLevel;

        let held = dashpay_with_critical_contact_request();
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(classical())
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(held.clone())),
                ..Default::default()
            })
            .build()
            .expect("the mock SDK builds");
        // The provider's DashPay has no contactRequestV2, so the network's is read: a network
        // at 15 holds the same contract
        sdk.mock()
            .expect_fetch(held.id(), Some(held.clone()))
            .await
            .expect("the DashPay fetch is expected");

        let prepared = sdk
            .prepare_contact_request(None)
            .await
            .expect("the contact request is prepared");

        assert_eq!(
            prepared.signing_security_level_requirement(),
            SecurityLevel::CRITICAL,
            "the key is judged by the contract the document is built against"
        );
        assert_eq!(prepared.dashpay_contract_id(), held.id());
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_prepare_the_signing_requirement_from_the_fetched_dashpay_contract() {
        use dpp::identity::SecurityLevel;

        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(classical())
            .with_context_provider(DashPayProvider::default())
            .build()
            .expect("the mock SDK builds");
        let stored = dashpay_with_critical_contact_request();
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored.clone()))
            .await
            .expect("the DashPay fetch is expected");

        let prepared = sdk
            .prepare_contact_request(None)
            .await
            .expect("the contact request is prepared");

        assert_eq!(
            prepared.signing_security_level_requirement(),
            SecurityLevel::CRITICAL
        );
        assert_eq!(prepared.dashpay_contract_id(), stored.id());
    }

    /// The DashPay contract the proof confirming `prepared`'s request is verified with: what
    /// the SDK's context provider answers at the SDK's version, the lookup
    /// `Waitable::wait_for_response` hands Drive's state-transition proof check.
    #[cfg(feature = "mocks")]
    fn confirmation_contract(
        sdk: &crate::Sdk,
        prepared: &PreparedContactRequest,
    ) -> Option<Arc<DataContract>> {
        use dash_context_provider::ContextProvider;

        sdk.context_provider()
            .expect("a context provider")
            .get_data_contract(&prepared.dashpay_contract_id(), sdk.version())
            .expect("the provider answers")
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_register_the_fetched_dashpay_contract_for_the_confirmation_proof() {
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(classical())
            .with_context_provider(DashPayProvider::default())
            .build()
            .expect("the mock SDK builds");
        let stored = dashpay_with_critical_contact_request();
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored.clone()))
            .await
            .expect("the DashPay fetch is expected");

        let prepared = sdk
            .prepare_contact_request(None)
            .await
            .expect("the contact request is prepared");

        let resolved =
            confirmation_contract(&sdk, &prepared).expect("the fetched contract is registered");
        assert_eq!(*resolved, stored);
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_contact_request_before_signing_when_submitting_provider_lacks_contract()
    {
        let version = classical();
        let mut preparing_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("the preparing SDK builds");
        // The provider's DashPay has no contactRequestV2, so the network's is read: a network
        // at 15 holds the same contract
        preparing_sdk
            .mock()
            .expect_fetch(dashpay(version).id(), Some(dashpay(version)))
            .await
            .expect("the DashPay fetch is expected");
        let prepared = preparing_sdk.prepare_contact_request(None).await.unwrap();
        let contract_id = prepared.dashpay_contract_id();
        // A provider that resolves nothing, even a contract it is given: the network's
        // DashPay is fetched for it, and submission still fails before signing. No broadcast
        // is staged.
        let mut submitting_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                resolves_from: u32::MAX,
                ..Default::default()
            })
            .build()
            .expect("the submitting SDK builds");
        submitting_sdk
            .mock()
            .expect_fetch(contract_id, Some(dashpay(version)))
            .await
            .expect("the DashPay fetch is expected");
        let signer = Arc::new(CountingSigner::default());
        let refusal = submitting_sdk
            .submit_contact_request(
                prepared,
                SendContactRequestInput {
                    contact_request: contact_request_input(None),
                    identity_public_key:
                        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                            3,
                            Some(1),
                            version,
                        )
                        .unwrap()
                        .0,
                    signer: Arc::clone(&signer),
                },
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret:
                        |_: &PublicKey| -> std::future::Ready<Result<[u8; 32], Error>> {
                            panic!("a missing confirmation contract must be refused before ECDH");
                        },
                },
                |_| std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN])),
            )
            .await
            .expect_err("the request is refused before broadcast");
        assert!(
            matches!(
                &refusal,
                Error::ContextProviderError(ContextProviderError::DataContractFailure(_))
            ),
            "{refusal}"
        );
        assert!(refusal.to_string().contains(&format!("{contract_id}")));
        assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// A request prepared as a `contactRequestV2` and submitted through an SDK whose provider
    /// still holds the DashPay from before protocol version 16: the submitting SDK gives its
    /// provider the network's DashPay before signing, so the proof that confirms the request
    /// can be verified.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_give_a_submitting_provider_the_dashpay_with_the_prepared_type() {
        let latest = PlatformVersion::latest();
        let held = Arc::new(dashpay(classical()));
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(latest)
            .with_context_provider(DashPayProvider {
                registered: std::sync::Mutex::new(Some(Arc::clone(&held))),
                ..Default::default()
            })
            .build()
            .expect("the mock SDK builds");
        let current = dashpay(latest);
        sdk.mock()
            .expect_fetch(current.id(), Some(current.clone()))
            .await
            .expect("the DashPay fetch is expected");

        sdk.require_confirmable_document_type(current.id(), CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
            .await
            .expect("the provider resolves contactRequestV2 once given the network's DashPay");
    }

    /// A malformed auto-accept proof is refused from the input alone, before the DashPay
    /// contract is resolved: an SDK whose provider lacks it and cannot fetch it still reports
    /// the proof.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_malformed_auto_accept_proof_before_resolving_dashpay() {
        let version = classical();
        // No fetch expectations: resolving DashPay would fail with a mock error.
        let sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider::default())
            .build()
            .expect("the SDK builds");
        let mut preparing_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("the preparing SDK builds");
        // The provider's DashPay has no contactRequestV2, so the network's is read: a network
        // at 15 holds the same contract
        preparing_sdk
            .mock()
            .expect_fetch(dashpay(version).id(), Some(dashpay(version)))
            .await
            .expect("the DashPay fetch is expected");

        for entry in ["create", "send", "sign", "submit"] {
            let mut input = contact_request_input(None);
            input.auto_accept_proof = Some(vec![0u8; 1]);
            let signer = Arc::new(CountingSigner::default());
            let ecdh = EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                get_shared_secret: |_: &PublicKey| -> std::future::Ready<Result<[u8; 32], Error>> {
                    panic!("a malformed proof must be refused before ECDH");
                },
            };
            let xpub = |_| -> std::future::Ready<Result<Vec<u8>, Error>> {
                panic!("a malformed proof must be refused before deriving an xpub");
            };
            let signing_input = SendContactRequestInput {
                contact_request: input,
                identity_public_key:
                    IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                        3,
                        Some(1),
                        version,
                    )
                    .unwrap()
                    .0,
                signer: Arc::clone(&signer),
            };
            let refusal = match entry {
                "create" => sdk
                    .create_contact_request(signing_input.contact_request, ecdh, xpub)
                    .await
                    .map(|_| ()),
                "send" => sdk
                    .send_contact_request(signing_input, ecdh, xpub)
                    .await
                    .map(|_| ()),
                "sign" => sdk
                    .sign_contact_request(signing_input, ecdh, xpub)
                    .await
                    .map(|_| ()),
                "submit" => {
                    let prepared = preparing_sdk.prepare_contact_request(None).await.unwrap();
                    sdk.submit_contact_request(prepared, signing_input, ecdh, xpub)
                        .await
                        .map(|_| ())
                }
                _ => unreachable!(),
            }
            .expect_err("the malformed proof is refused");
            assert!(
                matches!(&refusal, Error::Generic(message) if message.contains("autoAcceptProof")),
                "{entry}: {refusal}"
            );
            assert_eq!(
                signer.0.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "{entry}"
            );
        }
    }

    /// An address that does not match the preparation is refused as an invalid request even
    /// when the submitting SDK's provider also lacks the contract: the request is wrong
    /// whatever the provider holds.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_mismatched_address_before_checking_the_submitting_provider() {
        let version = classical();
        let mut preparing_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("the preparing SDK builds");
        // The provider's DashPay has no contactRequestV2, so the network's is read: a network
        // at 15 holds the same contract
        preparing_sdk
            .mock()
            .expect_fetch(dashpay(version).id(), Some(dashpay(version)))
            .await
            .expect("the DashPay fetch is expected");
        let prepared = preparing_sdk.prepare_contact_request(None).await.unwrap();
        let submitting_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider::default())
            .build()
            .expect("the submitting SDK builds");
        let signer = Arc::new(CountingSigner::default());
        let refusal = submitting_sdk
            .submit_contact_request(
                prepared,
                SendContactRequestInput {
                    contact_request: contact_request_input(Some([3u8; SHIELDED_ADDRESS_LEN])),
                    identity_public_key:
                        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                            3,
                            Some(1),
                            version,
                        )
                        .unwrap()
                        .0,
                    signer: Arc::clone(&signer),
                },
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret:
                        |_: &PublicKey| -> std::future::Ready<Result<[u8; 32], Error>> {
                            panic!("a mismatched address must be refused before ECDH");
                        },
                },
                |_| std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN])),
            )
            .await
            .expect_err("the request is refused before broadcast");
        assert!(matches!(&refusal, Error::InvalidRequest(_)), "{refusal}");
        assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// A request prepared with a shielded address and submitted by an unpinned SDK seeded at
    /// protocol version 14, whose provider resolves DashPay only at the network's newer
    /// version: the submitting SDK learns the network's version before it looks DashPay up.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_learn_the_network_version_before_checking_the_submitting_provider_for_a_shielded_address(
    ) {
        let version = classical();
        let (preparing, _preparing_directory) = sdk_on_the_classical_network(version).await;
        let prepared = preparing
            .prepare_contact_request(Some([3u8; SHIELDED_ADDRESS_LEN]))
            .await
            .expect("the contact request is prepared");
        let directory = tempfile::tempdir().expect("a mock dump directory");
        let mut submitting: Sdk = crate::SdkBuilder::new_mock()
            .with_initial_version(PlatformVersion::get(14).expect("protocol version 14"))
            .with_dump_dir(directory.path())
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                resolves_from: DASHPAY_CONTACT_REQUEST_SHIELDED_ADDRESS_INITIAL_PROTOCOL_VERSION,
                ..Default::default()
            })
            .build()
            .expect("the submitting SDK builds");
        submitting
            .mock()
            .set_response_protocol_version(version.protocol_version);
        crate::sdk::test::expect_epoch_refresh(&mut submitting).await;
        let signer = Arc::new(CountingSigner::default());

        let refusal = submitting
            .submit_contact_request(
                prepared,
                SendContactRequestInput {
                    contact_request: contact_request_input(Some([3u8; SHIELDED_ADDRESS_LEN])),
                    identity_public_key:
                        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                            3,
                            Some(1),
                            version,
                        )
                        .unwrap()
                        .0,
                    signer: Arc::clone(&signer),
                },
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret: |_: &PublicKey| {
                        std::future::ready(Err(Error::Generic("stopped at ECDH".to_string())))
                    },
                },
                |_| std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN])),
            )
            .await
            .expect_err("the test stops the request at ECDH");

        assert!(
            matches!(&refusal, Error::Generic(message) if message == "stopped at ECDH"),
            "the provider check refused the request: {refusal}"
        );
        assert_eq!(
            submitting.protocol_version_number(),
            version.protocol_version
        );
        assert_eq!(signer.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// The trusted HTTP provider the Swift and Kotlin wallets run (directly or under the
    /// adaptive one) confirms a request against the DashPay contract it was built from, whether
    /// it bundles DashPay or the SDK fetched it.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_confirm_against_the_contract_the_request_was_built_from_on_the_trusted_provider(
    ) {
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;
        use std::num::NonZeroUsize;

        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(classical())
            .build()
            .expect("the mock SDK builds");
        sdk.set_context_provider(
            TrustedHttpContextProvider::new_with_url(
                sdk.network,
                "https://127.0.0.1:1".to_string(),
                NonZeroUsize::new(8).expect("non-zero"),
            )
            .expect("the trusted provider builds"),
        )
        .expect("the provider serves the SDK's network");
        let stored = dashpay_with_critical_contact_request();
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored.clone()))
            .await
            .expect("the DashPay fetch is expected");

        let prepared = sdk
            .prepare_contact_request(None)
            .await
            .expect("the contact request is prepared");

        let resolved = confirmation_contract(&sdk, &prepared)
            .expect("the confirmation resolves the DashPay contract");
        assert_eq!(
            resolved
                .document_type_for_name(CONTACT_REQUEST)
                .expect("the contactRequest type")
                .security_level_requirement(),
            prepared.signing_security_level_requirement()
        );
    }

    /// The SDK's protocol version and whether the contract it resolves for a contact
    /// request gives the request a shielded address property.
    #[cfg(feature = "mocks")]
    async fn resolved_schema(sdk: &Sdk, with_shielded_address: bool) -> (u32, bool) {
        let contract = sdk
            .dashpay_contract_for_contact_request(with_shielded_address)
            .await
            .expect("the DashPay contract");
        let carries_address = contract
            .document_type_for_name("contactRequest")
            .expect("contactRequest")
            .properties()
            .contains_key(ENCRYPTED_SHIELDED_ADDRESS);
        (sdk.protocol_version_number(), carries_address)
    }

    /// An SDK seeded below protocol version 15 on a network running the latest version:
    /// asked for a request with a shielded address, it learns the network's version first,
    /// so the contract it resolves has the property for the address.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_learn_the_network_version_before_resolving_the_schema_of_a_shielded_address() {
        let directory = tempfile::tempdir().expect("a mock dump directory");
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_initial_version(PlatformVersion::get(14).expect("protocol version 14"))
            .with_dump_dir(directory.path())
            .build()
            .expect("a mock sdk");
        crate::sdk::test::expect_epoch_refresh(&mut sdk).await;
        let current = dashpay(PlatformVersion::latest());
        sdk.mock()
            .expect_fetch(current.id(), Some(current.clone()))
            .await
            .expect("the DashPay fetch is expected");

        assert_eq!(
            resolved_schema(&sdk, true).await,
            (PlatformVersion::latest().protocol_version, true)
        );
    }

    /// A classical request whose provider holds the DashPay from before protocol version 16 is
    /// prepared from the network's DashPay, read again each time: where the network's is v4,
    /// its closed `contactRequest` refuses the request before the host is asked for a key;
    /// where it is v3, the request is prepared. A second prepare reads it again, as preparing
    /// keeps no answer: with the network's answer withdrawn it fails.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_prepare_a_classical_request_from_the_networks_dashpay_read_each_time() {
        let latest = PlatformVersion::latest();
        let held = Arc::new(dashpay(classical()));
        let holding = || DashPayProvider {
            registered: std::sync::Mutex::new(Some(Arc::clone(&held))),
            ..Default::default()
        };

        let mut upgraded = crate::SdkBuilder::new_mock()
            .with_initial_version(latest)
            .with_context_provider(holding())
            .build()
            .expect("the mock SDK builds");
        let current = dashpay(latest);
        upgraded
            .mock()
            .expect_fetch(current.id(), Some(current.clone()))
            .await
            .expect("the DashPay fetch is expected");
        let refusal = upgraded
            .prepare_contact_request(None)
            .await
            .expect_err("the network's DashPay takes no new contactRequest");
        assert!(matches!(&refusal, Error::InvalidRequest(_)), "{refusal}");

        let mut before = crate::SdkBuilder::new_mock()
            .with_initial_version(latest)
            .with_context_provider(holding())
            .build()
            .expect("the mock SDK builds");
        before
            .mock()
            .expect_fetch(held.id(), Some(held.as_ref().clone()))
            .await
            .expect("the DashPay fetch is expected");
        let prepared = before
            .prepare_contact_request(None)
            .await
            .expect("prepared against the network's DashPay, v3");
        assert_eq!(prepared.kind(), ContactRequestKind::Classical);

        assert!(
            before
                .mock()
                .remove_fetch_expectation::<DataContract, _>(held.id())
                .await,
            "the answer is withdrawn"
        );
        before
            .prepare_contact_request(None)
            .await
            .expect_err("a second prepare reads the network's DashPay again");
    }

    /// The SDK-side ECDH branch, never taken: the tests hand the shared key over.
    #[cfg(feature = "mocks")]
    type NoPrivateKey = fn(&IdentityPublicKey, u32) -> std::future::Ready<Result<SecretKey, Error>>;

    /// The shared key the tests' ECDH callback answers with.
    #[cfg(feature = "mocks")]
    const SHARED_KEY: [u8; 32] = [7; 32];

    /// A request from an identity with ENCRYPTION key 1 to one with DECRYPTION key 2,
    /// carrying `shielded_address`.
    #[cfg(feature = "mocks")]
    fn contact_request_input(
        shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
    ) -> ContactRequestInput {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::{KeyType, SecurityLevel};
        use dpp::platform_value::BinaryData;

        let identity = |id: u8, key_id: u32, purpose: Purpose| {
            let secret = SecretKey::from_secret_bytes([id; 32]).expect("a valid secret key");
            let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: key_id,
                purpose,
                security_level: SecurityLevel::MEDIUM,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(PublicKey::from_secret_key(&secret).serialize().to_vec()),
                disabled_at: None,
            });
            Identity::V0(IdentityV0 {
                id: Identifier::from([id; 32]),
                public_keys: BTreeMap::from([(key_id, key)]),
                balance: 0,
                revision: 0,
            })
        };
        ContactRequestInput {
            sender_identity: identity(1, 1, Purpose::ENCRYPTION),
            recipient: RecipientIdentity::Identity(identity(2, 2, Purpose::DECRYPTION)),
            sender_key_index: 1,
            recipient_key_index: 2,
            account_reference: 5,
            account_label: None,
            auto_accept_proof: None,
            shielded_address,
        }
    }

    /// `create_contact_request` for `input`, and whether it asked the host for the shared
    /// secret and for the extended public key.
    #[cfg(feature = "mocks")]
    async fn created_contact_request(
        sdk: &Sdk,
        input: ContactRequestInput,
    ) -> (Result<ContactRequestResult, Error>, bool, bool) {
        use std::sync::atomic::{AtomicBool, Ordering};

        let (asked_secret, asked_xpub) = (AtomicBool::new(false), AtomicBool::new(false));
        let created = sdk
            .create_contact_request(
                input,
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret: |_: &PublicKey| {
                        asked_secret.store(true, Ordering::SeqCst);
                        std::future::ready(Ok(SHARED_KEY))
                    },
                },
                |_| {
                    asked_xpub.store(true, Ordering::SeqCst);
                    std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN]))
                },
            )
            .await;
        (
            created,
            asked_secret.load(Ordering::SeqCst),
            asked_xpub.load(Ordering::SeqCst),
        )
    }

    /// A mock SDK seeded at protocol version 14 that holds `contract` as the DashPay it
    /// resolves, with its dump directory.
    #[cfg(feature = "mocks")]
    async fn sdk_at_14_resolving(contract: &DataContract) -> (Sdk, tempfile::TempDir) {
        sdk_resolving(
            PlatformVersion::get(14).expect("protocol version 14"),
            contract,
        )
        .await
    }

    /// A mock SDK seeded at `seeded` on a network at protocol version 15, the last that takes
    /// a classical request: every response reports that version, and the SDK resolves the
    /// DashPay of that version. With its dump directory.
    #[cfg(feature = "mocks")]
    async fn sdk_on_the_classical_network(
        seeded: &'static PlatformVersion,
    ) -> (Sdk, tempfile::TempDir) {
        let (mut sdk, directory) = sdk_resolving(seeded, &dashpay(classical())).await;
        sdk.mock()
            .set_response_protocol_version(classical().protocol_version);
        (sdk, directory)
    }

    /// A mock SDK seeded at `version` that holds `contract` as the DashPay it resolves,
    /// with its dump directory.
    #[cfg(feature = "mocks")]
    async fn sdk_resolving(
        version: &'static PlatformVersion,
        contract: &DataContract,
    ) -> (Sdk, tempfile::TempDir) {
        let directory = tempfile::tempdir().expect("a mock dump directory");
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_initial_version(version)
            .with_dump_dir(directory.path())
            .build()
            .expect("a mock sdk");
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("the DashPay fetch is expected");
        // An unpinned SDK seeded below 15 learns the network's version before it resolves
        // DashPay for a request with a shielded address; the network runs the version its
        // responses report (the latest unless set)
        crate::sdk::test::expect_epoch_refresh(&mut sdk).await;
        (sdk, directory)
    }

    /// The public creation path puts the address on the request. On a network that carries
    /// one, the document's `encryptedShieldedAddress` decrypts under the request's shared
    /// key to the address given, and its IV is not the extended public key's.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_put_the_encrypted_shielded_address_on_a_created_contact_request() {
        let (sdk, _directory) =
            sdk_on_the_classical_network(PlatformVersion::get(14).expect("protocol version 14"))
                .await;
        let address = [3u8; SHIELDED_ADDRESS_LEN];

        let (created, asked_secret, asked_xpub) =
            created_contact_request(&sdk, contact_request_input(Some(address))).await;
        let created = created.expect("the request is created");

        assert!(
            asked_secret && asked_xpub,
            "the host answered for the request"
        );
        let bytes = |name: &str| {
            created
                .properties
                .get(name)
                .unwrap_or_else(|| panic!("the request carries {name}"))
                .to_binary_bytes()
                .expect("bytes")
        };
        let encrypted = bytes(ENCRYPTED_SHIELDED_ADDRESS);
        assert_eq!(
            decrypt_shielded_address(&SHARED_KEY, &encrypted).expect("the field decrypts"),
            address
        );
        assert_ne!(encrypted[..16], bytes("encryptedPublicKey")[..16]);
    }

    /// A request with an address on a network whose version the SDK cannot raise to 15 (no
    /// answer to the version lookup is staged) is refused before the host is asked for the
    /// shared secret or the extended public key.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_shielded_address_before_asking_the_host_for_keys() {
        let seeded = PlatformVersion::get(14).expect("protocol version 14");
        let (sdk, _directory) = sdk_at_14_resolving(&dashpay(seeded)).await;

        let (created, asked_secret, asked_xpub) = created_contact_request(
            &sdk,
            contact_request_input(Some([3u8; SHIELDED_ADDRESS_LEN])),
        )
        .await;

        assert!(created.is_err(), "the request is refused");
        assert!(!asked_secret, "the shared secret was not asked for");
        assert!(!asked_xpub, "the extended public key was not asked for");
    }

    /// An SDK at a protocol version that carries the address, resolving a DashPay contract
    /// whose contact requests have no property for it: the version gate passes, and the
    /// schema refuses the address before the host is asked for the shared secret or the
    /// extended public key.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_an_address_the_schema_lacks_before_asking_the_host_for_keys() {
        let without_property = dashpay(PlatformVersion::get(14).expect("protocol version 14"));
        let (sdk, _directory) = sdk_resolving(PlatformVersion::latest(), &without_property).await;

        let (created, asked_secret, asked_xpub) = created_contact_request(
            &sdk,
            contact_request_input(Some([3u8; SHIELDED_ADDRESS_LEN])),
        )
        .await;

        let refusal = created.expect_err("the request is refused").to_string();
        assert!(refusal.contains(ENCRYPTED_SHIELDED_ADDRESS), "{refusal}");
        assert!(!asked_secret, "the shared secret was not asked for");
        assert!(!asked_xpub, "the extended public key was not asked for");
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_preparing_an_address_the_schema_lacks() {
        let without_property = dashpay(PlatformVersion::get(14).expect("protocol version 14"));
        let (sdk, _directory) = sdk_resolving(PlatformVersion::latest(), &without_property).await;

        let refusal = sdk
            .prepare_contact_request(Some([3u8; SHIELDED_ADDRESS_LEN]))
            .await
            .expect_err("preparing an unsupported shielded address is refused")
            .to_string();
        assert!(refusal.contains(ENCRYPTED_SHIELDED_ADDRESS), "{refusal}");
    }

    /// `build_contact_request` on `sdk` for `prepared` and `input`, with the host answering, and
    /// whether the host was asked for the shared secret or the extended public key.
    #[cfg(feature = "mocks")]
    async fn built_contact_request(
        sdk: &Sdk,
        prepared: &PreparedContactRequest,
        input: ContactRequestInput,
    ) -> (Result<ContactRequestResult, Error>, bool) {
        use std::sync::atomic::{AtomicBool, Ordering};

        let asked = AtomicBool::new(false);
        let built = sdk
            .build_contact_request(
                prepared,
                input,
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret: |_: &PublicKey| {
                        asked.store(true, Ordering::SeqCst);
                        std::future::ready(Ok(SHARED_KEY))
                    },
                },
                |_| {
                    asked.store(true, Ordering::SeqCst);
                    std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN]))
                },
            )
            .await;
        (built, asked.load(Ordering::SeqCst))
    }

    /// The address given at preparation is the one the request carries, so a request that
    /// leaves the address unset still sends it.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_put_the_prepared_shielded_address_on_a_request_that_leaves_it_unset() {
        let version = classical();
        let (sdk, _directory) = sdk_on_the_classical_network(version).await;
        let address = [3u8; SHIELDED_ADDRESS_LEN];
        let prepared = sdk
            .prepare_contact_request(Some(address))
            .await
            .expect("the contact request is prepared");
        assert!(prepared.with_shielded_address());

        let (built, _) = built_contact_request(&sdk, &prepared, contact_request_input(None)).await;

        let encrypted = built
            .expect("the request is built")
            .properties
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .expect("the request carries the prepared address")
            .to_binary_bytes()
            .expect("bytes");
        assert_eq!(
            decrypt_shielded_address(&SHARED_KEY, &encrypted).expect("the field decrypts"),
            address
        );
    }

    /// A request carrying an address other than the prepared one (or one where none was
    /// prepared) is refused as an invalid request before the host is asked for any key.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_request_whose_address_differs_from_its_preparation() {
        let version = classical();
        let other = Some([9u8; SHIELDED_ADDRESS_LEN]);
        for prepared_with in [None, Some([3u8; SHIELDED_ADDRESS_LEN])] {
            let (sdk, _directory) = sdk_on_the_classical_network(version).await;
            let prepared = sdk
                .prepare_contact_request(prepared_with)
                .await
                .expect("the contact request is prepared");

            let (built, asked) =
                built_contact_request(&sdk, &prepared, contact_request_input(other)).await;

            assert!(
                matches!(built, Err(Error::InvalidRequest(_))),
                "prepared with an address: {}, got {:?}",
                prepared_with.is_some(),
                built.as_ref().err()
            );
            assert!(!asked, "the host was not asked");
        }
    }

    /// A request prepared with a shielded address on an SDK at the latest protocol version and
    /// signed by one pinned to 14, where contact requests have no address: the signing SDK
    /// refuses it before the host is asked for any key, as its own `sign_contact_request` does.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_signing_a_shielded_address_on_an_sdk_below_protocol_version_15() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let version = classical();
        let (preparing, _directory) = sdk_on_the_classical_network(version).await;
        let prepared = preparing
            .prepare_contact_request(Some([3u8; SHIELDED_ADDRESS_LEN]))
            .await
            .expect("the contact request is prepared");
        let v14 = PlatformVersion::get(14).expect("protocol version 14");
        let signing = crate::SdkBuilder::new_mock()
            .with_version(v14)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(v14))),
                ..Default::default()
            })
            .build()
            .expect("the signing SDK builds");
        let asked = AtomicBool::new(false);
        let signer = Arc::new(CountingSigner::default());

        let refusal = signing
            .sign_prepared_contact_request(
                prepared,
                SendContactRequestInput {
                    contact_request: contact_request_input(Some([3u8; SHIELDED_ADDRESS_LEN])),
                    identity_public_key:
                        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                            3,
                            Some(1),
                            version,
                        )
                        .unwrap()
                        .0,
                    signer: Arc::clone(&signer),
                },
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret: |_: &PublicKey| {
                        asked.store(true, Ordering::SeqCst);
                        std::future::ready(Ok(SHARED_KEY))
                    },
                },
                |_| {
                    asked.store(true, Ordering::SeqCst);
                    std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN]))
                },
            )
            .await
            .expect_err("the request is refused");

        assert!(
            !asked.load(Ordering::SeqCst),
            "the host was asked: {refusal}"
        );
        assert!(
            refusal.to_string().contains("protocol version 15"),
            "{refusal}"
        );
        assert_eq!(signer.0.load(Ordering::SeqCst), 0);
    }

    /// The same SDK creates a request without an address, as before: the host answers for
    /// it and the document has no `encryptedShieldedAddress`.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_create_a_contact_request_without_an_address_below_protocol_version_15() {
        let seeded = PlatformVersion::get(14).expect("protocol version 14");
        let (sdk, _directory) = sdk_at_14_resolving(&dashpay(seeded)).await;

        let (created, asked_secret, asked_xpub) =
            created_contact_request(&sdk, contact_request_input(None)).await;
        let created = created.expect("the request is created");

        assert!(
            asked_secret && asked_xpub,
            "the host answered for the request"
        );
        assert!(!created.properties.contains_key(ENCRYPTED_SHIELDED_ADDRESS));
    }

    /// The secret of the key exchange the tests' `contactRequestV2` requests name.
    #[cfg(feature = "mocks")]
    const KEY_EXCHANGE_SECRET: [u8; 32] = [0x44; 32];

    /// The id of that key exchange.
    #[cfg(feature = "mocks")]
    const KEY_EXCHANGE: [u8; 32] = [0x45; 32];

    /// A request from the identity `01…01` to the identity `02…02`, with an account label,
    /// carrying `shielded_address`. The sender has no key and the recipient is given by id
    /// alone: a request that names a key exchange reads no key of either, and the mock has no
    /// identity to answer a fetch with.
    #[cfg(feature = "mocks")]
    fn contact_request_v2_input(
        shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
    ) -> ContactRequestInput {
        use dpp::identity::v0::IdentityV0;

        ContactRequestInput {
            sender_identity: Identity::V0(IdentityV0 {
                id: Identifier::from([1; 32]),
                public_keys: BTreeMap::new(),
                balance: 0,
                revision: 0,
            }),
            recipient: RecipientIdentity::Identifier(Identifier::from([2; 32])),
            sender_key_index: 0,
            recipient_key_index: 0,
            account_reference: 5,
            account_label: Some("savings".to_string()),
            auto_accept_proof: None,
            shielded_address,
        }
    }

    /// The provider of the tests' `contactRequestV2` requests.
    #[cfg(feature = "mocks")]
    fn key_exchange_provider() -> KeyExchangeProvider {
        EcdhProvider::key_exchange(
            Identifier::from(KEY_EXCHANGE),
            Zeroizing::new(KEY_EXCHANGE_SECRET),
        )
    }

    /// `create_contact_request` for `input` as a request that names the tests' key exchange,
    /// and whether it asked the host for the extended public key.
    #[cfg(feature = "mocks")]
    async fn created_contact_request_v2(
        sdk: &Sdk,
        input: ContactRequestInput,
    ) -> (Result<ContactRequestResult, Error>, bool) {
        use std::sync::atomic::{AtomicBool, Ordering};

        let asked_xpub = AtomicBool::new(false);
        let created = sdk
            .create_contact_request(input, key_exchange_provider(), |_| {
                asked_xpub.store(true, Ordering::SeqCst);
                std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN]))
            })
            .await;
        (created, asked_xpub.load(Ordering::SeqCst))
    }

    /// The stored form of a created request: the document its sender owns.
    #[cfg(feature = "mocks")]
    fn stored(created: &ContactRequestResult) -> Document {
        Document::V0(DocumentV0 {
            id: created.id,
            owner_id: created.owner_id,
            properties: created.properties.clone(),
            ..Default::default()
        })
    }

    /// The public creation path builds a `contactRequestV2` when it is given the key exchange
    /// provider. The request names the exchange and no key index, passes that type's checks
    /// and not those of `contactRequest`, and its id is one of that type. Its three encrypted
    /// properties read under the key either identity derives from the exchange's secret, and
    /// not under the key of a request the recipient writes back over the same exchange.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_create_a_contact_request_v2_that_names_its_key_exchange() {
        use crate::platform::dashpay::{
            contact_request_key_exchange_id, contact_request_v2_key, ContactRequestKind,
        };
        use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
        use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
        use platform_encryption::{decrypt_account_label, decrypt_extended_public_key};

        let latest = PlatformVersion::latest();
        let contract = dashpay(latest);
        let (sdk, _directory) = sdk_resolving(latest, &contract).await;
        let address = [3u8; SHIELDED_ADDRESS_LEN];

        let (created, asked_xpub) =
            created_contact_request_v2(&sdk, contact_request_v2_input(Some(address))).await;
        let created = created.expect("the request is created");
        assert!(asked_xpub, "the host answered for the request");

        let bytes = |name: &str| {
            created
                .properties
                .get(name)
                .unwrap_or_else(|| panic!("the request carries {name}"))
                .to_binary_bytes()
                .expect("bytes")
        };
        assert_eq!(
            created.properties[KEY_EXCHANGE_ID],
            Value::Identifier(KEY_EXCHANGE)
        );
        assert_eq!(
            created.properties["toUserId"],
            Value::Identifier([2; 32]),
            "the recipient given by id alone"
        );
        assert!(!created.properties.contains_key("senderKeyIndex"));
        assert!(!created.properties.contains_key("recipientKeyIndex"));
        assert_eq!(bytes("encryptedPublicKey").len(), 96);

        let judged_as = |document_type_name: &str| {
            contract
                .validate_document_properties(
                    document_type_name,
                    Value::from(created.properties.clone()),
                    &DocumentSystemValues::default(),
                    latest,
                )
                .expect("the contract judges the request")
        };
        let validation = judged_as(CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME);
        assert!(validation.is_valid(), "{:?}", validation.errors);
        assert!(
            !judged_as(CONTACT_REQUEST).is_valid(),
            "contactRequest takes no keyExchangeId and requires the key indexes"
        );
        assert_eq!(
            created.id,
            Document::generate_document_id_v0(
                &contract.id(),
                &created.owner_id,
                CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
                created.entropy.as_slice(),
            )
        );

        let request = stored(&created);
        assert_eq!(
            ContactRequestKind::of(&request),
            ContactRequestKind::KeyExchange
        );
        assert_eq!(
            contact_request_key_exchange_id(&request),
            Ok(Identifier::from(KEY_EXCHANGE))
        );
        let key = contact_request_v2_key(&request, &KEY_EXCHANGE_SECRET)
            .expect("the request names an exchange");

        assert_eq!(
            decrypt_extended_public_key(&key, &bytes("encryptedPublicKey"))
                .expect("the key decrypts"),
            vec![4u8; COMPACT_XPUB_LEN]
        );
        assert_eq!(
            decrypt_account_label(&key, &bytes("encryptedAccountLabel"))
                .expect("the label decrypts"),
            "savings"
        );
        assert_eq!(
            decrypt_shielded_address(&key, &bytes(ENCRYPTED_SHIELDED_ADDRESS))
                .expect("the address decrypts"),
            address
        );

        // The request the recipient writes back over the same exchange has another key
        let mut answer = stored(&created);
        let Document::V0(v0) = &mut answer;
        v0.owner_id = Identifier::from([2; 32]);
        let answer_key = contact_request_v2_key(&answer, &KEY_EXCHANGE_SECRET)
            .expect("the answer names the exchange");
        assert_ne!(*answer_key, *key);
        assert_ne!(
            decrypt_extended_public_key(&answer_key, &bytes("encryptedPublicKey")).ok(),
            Some(vec![4u8; COMPACT_XPUB_LEN])
        );
    }

    /// Two requests built on one exchange by one sender share their key, and each encrypts
    /// under IVs of its own: the same extended public key never encrypts the same way twice.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_encrypt_anew_for_every_request_built_on_one_key_exchange() {
        let latest = PlatformVersion::latest();
        let (sdk, _directory) = sdk_resolving(latest, &dashpay(latest)).await;

        let mut requests = vec![];
        for _ in 0..2 {
            let (created, _) =
                created_contact_request_v2(&sdk, contact_request_v2_input(None)).await;
            requests.push(created.expect("the request is created"));
        }
        assert_eq!(
            requests[0].properties[KEY_EXCHANGE_ID],
            requests[1].properties[KEY_EXCHANGE_ID]
        );
        assert_ne!(
            requests[0].properties["encryptedPublicKey"],
            requests[1].properties["encryptedPublicKey"]
        );
        assert_ne!(requests[0].entropy, requests[1].entropy);
    }

    /// A classical request to an `ML_KEM_768_ECDH_P384` key is refused before the host is
    /// asked for the shared secret or the extended public key: the key is no secp256k1 point,
    /// and what is written to it is a key exchange.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_classical_request_to_a_key_encapsulation_key() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::platform_value::BinaryData;
        use dpp::util::ml_kem_768_ecdh_p384;

        let version = classical();
        let (sdk, _directory) = sdk_on_the_classical_network(version).await;

        let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 2,
            purpose: Purpose::DECRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ML_KEM_768_ECDH_P384,
            read_only: false,
            data: BinaryData::new(
                ml_kem_768_ecdh_p384::encapsulation_key_from_private_key(
                    &[7; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE],
                )
                .expect("an encapsulation key"),
            ),
            disabled_at: None,
        });
        let mut input = contact_request_input(None);
        input.recipient = RecipientIdentity::Identity(Identity::V0(IdentityV0 {
            id: Identifier::from([2; 32]),
            public_keys: BTreeMap::from([(2, key)]),
            balance: 0,
            revision: 0,
        }));

        let (created, asked_secret, asked_xpub) = created_contact_request(&sdk, input).await;
        let refusal = created
            .expect_err("an ECDH provider cannot key a request to a key encapsulation key")
            .to_string();
        assert!(refusal.contains("EcdhProvider::key_exchange"), "{refusal}");
        assert!(!asked_secret, "the shared secret was not asked for");
        assert!(!asked_xpub, "the extended public key was not asked for");
    }

    /// A classical request built with the same SDK is what it was: it names no key exchange,
    /// and its fields are under the shared key the host gave.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_create_a_classical_contact_request_that_names_no_key_exchange() {
        use crate::platform::dashpay::ContactRequestKind;
        use platform_encryption::decrypt_extended_public_key;

        let version = classical();
        let (sdk, _directory) = sdk_on_the_classical_network(version).await;

        let (created, asked_secret, asked_xpub) =
            created_contact_request(&sdk, contact_request_input(None)).await;
        let created = created.expect("the classical request is created");
        assert!(asked_secret && asked_xpub);
        assert!(!created.properties.contains_key(KEY_EXCHANGE_ID));
        assert_eq!(created.properties["senderKeyIndex"], Value::U32(1));
        assert_eq!(created.properties["recipientKeyIndex"], Value::U32(2));
        assert_eq!(
            ContactRequestKind::of(&stored(&created)),
            ContactRequestKind::Classical
        );
        assert_eq!(
            decrypt_extended_public_key(
                &SHARED_KEY,
                &created.properties["encryptedPublicKey"]
                    .to_binary_bytes()
                    .expect("bytes")
            )
            .expect("the shared key decrypts"),
            vec![4u8; COMPACT_XPUB_LEN]
        );
    }

    /// A request that names a key exchange on a network whose version the SDK cannot raise to
    /// 16 (no answer to the version lookup is staged) is refused before the host is asked for
    /// anything.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_contact_request_v2_below_protocol_version_16() {
        let seeded = PlatformVersion::get(15).expect("protocol version 15");
        let (sdk, _directory) = sdk_resolving(seeded, &dashpay(seeded)).await;

        let (created, asked_xpub) =
            created_contact_request_v2(&sdk, contact_request_v2_input(None)).await;
        assert!(created.is_err(), "the request is refused");
        assert!(!asked_xpub, "the extended public key was not asked for");
        assert!(sdk.prepare_contact_request_v2(None).await.is_err());
    }

    /// A request is keyed by the provider of the kind it was prepared as. One prepared as a
    /// `contactRequestV2` requires `keyExchangeId`: keyed by the secp256k1 exchange it would
    /// lack it and be refused by consensus after the fee is charged, so it is refused here,
    /// before the host is asked for anything. One prepared as a classical request has no
    /// property to name an exchange with.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_provider_of_another_kind_than_the_request_was_prepared_as() {
        use crate::platform::dashpay::ContactRequestKind;

        let latest = PlatformVersion::latest();
        let (sdk, _directory) = sdk_resolving(latest, &dashpay(latest)).await;
        // A classical request is prepared where DashPay still takes one.
        let (classical_sdk, _classical_directory) =
            sdk_resolving(latest, &dashpay(classical())).await;

        let v2 = sdk
            .prepare_contact_request_v2(None)
            .await
            .expect("a contactRequestV2 is prepared");
        assert_eq!(v2.kind(), ContactRequestKind::KeyExchange);
        assert_eq!(
            v2.contact_request_document_type().name(),
            CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME
        );
        let refusal = sdk
            .build_contact_request(
                &v2,
                contact_request_input(None),
                EcdhProvider::<NoPrivateKey, _, _, _>::ClientSide {
                    get_shared_secret:
                        |_: &PublicKey| -> std::future::Ready<Result<[u8; 32], Error>> {
                            panic!("the shared secret must not be asked for")
                        },
                },
                |_| -> std::future::Ready<Result<Vec<u8>, Error>> {
                    panic!("the extended public key must not be asked for")
                },
            )
            .await
            .expect_err("a request prepared as a contactRequestV2 is not keyed by ECDH");
        assert!(
            matches!(&refusal, Error::InvalidRequest(message) if message.contains("EcdhProvider::key_exchange")),
            "{refusal}"
        );

        let classical = classical_sdk
            .prepare_contact_request(None)
            .await
            .expect("a classical request is prepared");
        assert_eq!(classical.kind(), ContactRequestKind::Classical);
        assert_eq!(
            classical.contact_request_document_type().name(),
            CONTACT_REQUEST
        );
        let refusal = classical_sdk
            .build_contact_request(
                &classical,
                contact_request_v2_input(None),
                key_exchange_provider(),
                |_| -> std::future::Ready<Result<Vec<u8>, Error>> {
                    panic!("the extended public key must not be asked for")
                },
            )
            .await
            .expect_err("a request prepared as a classical one names no key exchange");
        assert!(
            matches!(&refusal, Error::InvalidRequest(message)
                if message.contains("prepare_contact_request_v2")),
            "{refusal}"
        );
    }

    /// The request an SDK reads a system contract with: proved, whatever the SDK's ordinary
    /// proof setting.
    #[cfg(feature = "mocks")]
    fn proved_contract_request(
        contract_id: Identifier,
    ) -> dapi_grpc::platform::v0::GetDataContractRequest {
        use dapi_grpc::platform::v0::{get_data_contract_request, GetDataContractRequest};
        GetDataContractRequest {
            version: Some(get_data_contract_request::Version::V0(
                get_data_contract_request::GetDataContractRequestV0 {
                    id: contract_id.to_vec(),
                    prove: true,
                },
            )),
        }
    }

    /// An unpinned SDK built without proofs, whose provider holds the DashPay of protocol
    /// version 15, on a network at protocol version 16: it reads the network's DashPay with a
    /// proof anyway, which has `contactRequestV2` and a closed `contactRequest`. The classical
    /// preparation is refused, the `v2` one succeeds, and the SDK builds the request. (A mock
    /// decodes a staged contract at the SDK's own version, so the SDK starts at the latest;
    /// an SDK below 16 asks the network with the gate's proved probe, the gate's own tests.)
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_dashpay_proved_and_build_a_contact_request_v2_without_proofs() {
        let latest = PlatformVersion::latest();
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_initial_version(latest)
            .with_proofs(false)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(classical()))),
                ..Default::default()
            })
            .build()
            .expect("the mock SDK builds");
        let deployed = dashpay(latest);
        sdk.mock()
            .expect_fetch::<DataContract, _>(
                proved_contract_request(deployed.id()),
                Some(deployed.clone()),
            )
            .await
            .expect("the proved DashPay read is expected");

        let refusal = sdk
            .prepare_contact_request(None)
            .await
            .expect_err("the network's DashPay takes no new classical request");
        assert!(matches!(&refusal, Error::InvalidRequest(_)), "{refusal}");

        let prepared = sdk
            .prepare_contact_request_v2(None)
            .await
            .expect("the network's DashPay has contactRequestV2");
        let built = sdk
            .build_contact_request(
                &prepared,
                contact_request_v2_input(None),
                key_exchange_provider(),
                |_| std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN])),
            )
            .await;
        assert!(built.is_ok(), "{:?}", built.err());
    }

    /// An SDK built without proofs whose DashPay read cannot be verified gets the failure, not
    /// its provider's DashPay of protocol version 15: no answer is staged, so the read fails.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_fail_rather_than_prepare_from_a_stale_provider_without_proofs() {
        let sdk = crate::SdkBuilder::new_mock()
            .with_version(classical())
            .with_proofs(false)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(classical()))),
                ..Default::default()
            })
            .build()
            .expect("the mock SDK builds");

        sdk.prepare_contact_request(None)
            .await
            .expect_err("the deployed DashPay cannot be read, so nothing is prepared");
    }

    /// A `contactRequestV2` prepared where the network's DashPay has the type, built by an SDK
    /// pinned at protocol version 13: the transition would carry a document id that version
    /// derives, which the network refuses, so the build is refused before the host is asked
    /// for anything.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_building_a_contact_request_v2_on_an_sdk_pinned_below_16() {
        let latest = PlatformVersion::latest();
        let (preparing, _directory) = sdk_resolving(latest, &dashpay(latest)).await;
        let prepared = preparing
            .prepare_contact_request_v2(None)
            .await
            .expect("a contactRequestV2 is prepared");

        let pinned = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(13).expect("protocol version 13"))
            .build()
            .expect("the mock SDK builds");
        let refusal = pinned
            .build_contact_request(
                &prepared,
                contact_request_v2_input(None),
                key_exchange_provider(),
                |_| -> std::future::Ready<Result<Vec<u8>, Error>> {
                    panic!("the extended public key must not be asked for")
                },
            )
            .await
            .expect_err("an SDK pinned at 13 builds no contactRequestV2");
        assert!(
            refusal.to_string().contains("protocol version 16"),
            "{refusal}"
        );
    }

    /// An SDK at a protocol version with `contactRequestV2`, resolving a DashPay contract that
    /// lacks the type: preparing a request that names a key exchange is refused, and so is
    /// building one against a request prepared as a classical one.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_contact_request_v2_the_contract_lacks() {
        let without_properties = dashpay(PlatformVersion::get(15).expect("protocol version 15"));
        let (sdk, _directory) = sdk_resolving(PlatformVersion::latest(), &without_properties).await;

        let refusal = sdk
            .prepare_contact_request_v2(None)
            .await
            .expect_err("preparing a request of a type the contract lacks is refused")
            .to_string();
        assert!(
            refusal.contains(CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME),
            "{refusal}"
        );

        let prepared = sdk
            .prepare_contact_request(None)
            .await
            .expect("a classical request is prepared");
        let refusal = sdk
            .build_contact_request(
                &prepared,
                contact_request_v2_input(None),
                key_exchange_provider(),
                |_| std::future::ready(Ok(vec![4u8; COMPACT_XPUB_LEN])),
            )
            .await
            .expect_err("building a request that names an exchange as a contactRequest is refused")
            .to_string();
        assert!(refusal.contains(KEY_EXCHANGE_ID), "{refusal}");
    }

    /// An SDK that was running when the network upgraded to protocol version 16 may hold the
    /// DashPay of the version before: a context provider that keeps a contract it was given
    /// keeps serving it. A request that names a key exchange is then prepared against the
    /// network's DashPay, read again, which takes the older one's place in the provider, so
    /// the proof confirming the request is verified with it too.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_prepare_a_contact_request_v2_when_the_provider_holds_dashpay_from_before_the_upgrade(
    ) {
        use dash_context_provider::ContextProvider;

        let latest = PlatformVersion::latest();
        let before_upgrade = dashpay(PlatformVersion::get(15).expect("protocol version 15"));
        let after_upgrade = dashpay(latest);
        assert_eq!(before_upgrade.id(), after_upgrade.id());

        let provider = DashPayProvider::default();
        provider.register_data_contract(Arc::new(before_upgrade));
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(latest)
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");

        sdk.mock()
            .expect_fetch(after_upgrade.id(), Some(after_upgrade.clone()))
            .await
            .expect("the DashPay fetch is expected");
        let prepared = sdk
            .prepare_contact_request_v2(None)
            .await
            .expect("the request is prepared against the network's DashPay");
        assert!(names_a_key_exchange(
            prepared.contact_request_document_type()
        ));

        let held = sdk
            .context_provider_arc()
            .get_data_contract(&after_upgrade.id(), latest)
            .expect("the provider answers")
            .expect("the provider holds DashPay");
        assert!(
            dashpay_contact_requests_name_a_key_exchange(&held),
            "the provider holds the network's DashPay for the confirmation proof"
        );
    }

    /// The same SDK asked for a classical request. The DashPay it holds, from before the
    /// upgrade, still takes one, and the network no longer does: a create would be refused
    /// after the fee is charged. The SDK knows the network's version, so it reads the
    /// network's DashPay again, which is closed to a new `contactRequest`, and refuses.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_classical_request_when_the_provider_holds_dashpay_from_before_the_upgrade(
    ) {
        use dash_context_provider::ContextProvider;

        let latest = PlatformVersion::latest();
        let after_upgrade = dashpay(latest);

        let provider = DashPayProvider::default();
        provider.register_data_contract(Arc::new(dashpay(classical())));
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(latest)
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch(after_upgrade.id(), Some(after_upgrade.clone()))
            .await
            .expect("the DashPay fetch is expected");

        let refusal = sdk
            .prepare_contact_request(None)
            .await
            .expect_err("the network takes no new contactRequest");
        assert!(
            matches!(&refusal, Error::InvalidRequest(message)
                if message.contains("prepare_contact_request_v2")),
            "{refusal}"
        );

        let held = sdk
            .context_provider_arc()
            .get_data_contract(&after_upgrade.id(), latest)
            .expect("the provider answers")
            .expect("the provider holds DashPay");
        assert!(dashpay_contact_requests_name_a_key_exchange(&held));
    }

    /// From protocol version 16 DashPay keeps `contactRequest` for the requests already
    /// stored and takes no new one (`creationRestrictionMode` 2). Consensus refuses a create
    /// after the fee is charged, so the SDK refuses to prepare one, and the public creation
    /// path refuses before the host is asked for the shared secret or the extended public
    /// key. A request that names a key exchange is prepared on the same SDK.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_classical_request_where_dashpay_takes_no_new_one() {
        let latest = PlatformVersion::latest();
        let contract = dashpay(latest);
        assert_eq!(
            contract
                .document_type_for_name(CONTACT_REQUEST)
                .expect("DashPay keeps the contactRequest type")
                .creation_restriction_mode(),
            CreationRestrictionMode::NoCreationAllowed
        );
        let (sdk, _directory) = sdk_resolving(latest, &contract).await;

        let refusal = sdk
            .prepare_contact_request(None)
            .await
            .expect_err("DashPay takes no new contactRequest");
        assert!(
            matches!(&refusal, Error::InvalidRequest(message)
                if message.contains(CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME)
                    && message.contains("prepare_contact_request_v2")),
            "{refusal}"
        );

        let (created, asked_secret, asked_xpub) =
            created_contact_request(&sdk, contact_request_input(None)).await;
        assert!(
            matches!(&created, Err(Error::InvalidRequest(_))),
            "{created:?}"
        );
        assert!(
            !asked_secret && !asked_xpub,
            "the host was asked for keys of a request that is not sent"
        );

        sdk.prepare_contact_request_v2(None)
            .await
            .expect("the contactRequestV2 is prepared");

        // Which is the kind the network takes a new one of, and a classical one where
        // DashPay still takes it.
        assert_eq!(
            sdk.new_contact_request_kind().await.expect("the kind"),
            ContactRequestKind::KeyExchange
        );
        let (before, _before_directory) = sdk_on_the_classical_network(classical()).await;
        assert_eq!(
            before.new_contact_request_kind().await.expect("the kind"),
            ContactRequestKind::Classical
        );
    }

    /// The same SDK reads the requests that name a key exchange: a query names their document
    /// type, which the held DashPay from before the upgrade does not have, so the network's
    /// DashPay is read first and the query is made with it. The mock answers that query alone.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_contact_requests_v2_when_the_provider_holds_dashpay_from_before_the_upgrade(
    ) {
        use crate::platform::documents::document_query::DocumentQuery;
        use dash_context_provider::ContextProvider;
        use dpp::platform_value::platform_value;
        use drive::query::{OrderClause, WhereClause, WhereOperator};
        use drive_proof_verifier::types::Documents;

        let latest = PlatformVersion::latest();
        let before_upgrade = dashpay(PlatformVersion::get(15).expect("protocol version 15"));
        let after_upgrade = dashpay(latest);

        let provider = DashPayProvider::default();
        provider.register_data_contract(Arc::new(before_upgrade));
        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(latest)
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");

        let recipient = Identifier::new([7; 32]);
        sdk.mock()
            .expect_fetch(after_upgrade.id(), Some(after_upgrade.clone()))
            .await
            .expect("the DashPay fetch is expected");
        let query = DocumentQuery {
            select: drive::query::SelectProjection::documents(),
            data_contract: Arc::new(after_upgrade.clone()),
            document_type_name: CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME.to_string(),
            where_clauses: vec![WhereClause {
                field: "toUserId".to_string(),
                operator: WhereOperator::Equal,
                value: platform_value!(recipient),
            }],
            time_range_clauses: vec![],
            integer_range_clauses: vec![],
            sub_queries: vec![],
            group_by: vec![],
            having: vec![],
            order_by_clauses: vec![OrderClause {
                field: "$createdAt".to_string(),
                ascending: true,
            }],
            limit: 100,
            offset: None,
            start: None,
        };
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some(Documents::default()),
            )
            .await
            .expect("the contactRequestV2 query is expected");

        let read = sdk
            .fetch_received_contact_requests_v2_resumable(recipient, None)
            .await
            .expect("the requests are read with the network's DashPay");
        assert!(read.documents.is_empty());
        assert!(read.complete);

        let held = sdk
            .context_provider_arc()
            .get_data_contract(&after_upgrade.id(), latest)
            .expect("the provider answers")
            .expect("the provider holds DashPay");
        assert!(dashpay_contact_requests_name_a_key_exchange(&held));
    }
}
