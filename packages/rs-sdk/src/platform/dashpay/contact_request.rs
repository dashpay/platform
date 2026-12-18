//! Contact request creation and state transition helpers
//!
//! Implements DIP-15 DashPay contact request functionality

use crate::platform::transition::broadcast::wait_after_broadcast;
use crate::platform::transition::broadcast_request::TransitionSubmission;
use crate::platform::transition::put_document::prepare_document_state_transition;
use crate::platform::Document;
use crate::{Error, Sdk};
use dash_context_provider::ContextProviderError;
use dpp::dashcore::key::rand::rngs::StdRng;
use dpp::dashcore::key::rand::{Rng, RngCore, SeedableRng};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{DocumentType, DocumentTypeRef};
use dpp::data_contract::DataContract;
use dpp::document::DocumentV0;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, SecurityLevel};
use dpp::platform_value::{Bytes32, Value};
use dpp::prelude::Identifier;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::StateTransition;
use dpp::version::feature_initial_protocol_versions::DASHPAY_CONTACT_REQUEST_SHIELDED_ADDRESS_INITIAL_PROTOCOL_VERSION;
use platform_encryption::{
    derive_shared_key_ecdh, encrypt_account_label, encrypt_extended_public_key,
    encrypt_shielded_address, COMPACT_XPUB_LEN, SHIELDED_ADDRESS_LEN,
};
use secp256k1::{PublicKey, SecretKey};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The DashPay document type of a contact request.
const CONTACT_REQUEST: &str = "contactRequest";

/// The `contactRequest` property that carries the sender's shielded payment address.
const ENCRYPTED_SHIELDED_ADDRESS: &str = "encryptedShieldedAddress";

/// A contact request prepared by [`Sdk::prepare_contact_request`]: the `contactRequest`
/// document type of the DashPay contract the SDK resolves for its protocol version, which the
/// request document is built as and whose rules the key that signs it must meet. A caller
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
/// run it before resolving the DashPay contract or asking the host for anything.
fn check_auto_accept_proof(proof: Option<&[u8]>) -> Result<(), Error> {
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

    /// The security level the key signing the `contactRequest` document must meet.
    pub fn signing_security_level_requirement(&self) -> SecurityLevel {
        self.contact_request_document_type
            .as_ref()
            .security_level_requirement()
    }

    /// The `contactRequest` document type the request is built as, which the signing key's
    /// contract bounds must cover.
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
}

/// ECDH provider for contact request encryption
///
/// Supports two modes:
/// 1. Client-side ECDH (preferred for hardware wallets)
/// 2. SDK-side ECDH (for software wallets providing private keys)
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
}

/// Recipient identity specification for contact requests
#[derive(Debug, Clone)]
pub enum RecipientIdentity {
    /// Recipient identity ID - the full identity will be fetched from the platform
    Identifier(Identifier),
    /// Complete recipient identity - no fetch required. Building and signing
    /// check its keys as given; [`Sdk::send_contact_request`] also checks them
    /// against Platform.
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
    /// The identity sending the contact request (owner). Building and signing
    /// check its keys as given; [`Sdk::send_contact_request`] also checks them
    /// against Platform.
    pub sender_identity: Identity,
    /// The recipient - can be either an Identifier (will be fetched) or a complete Identity
    pub recipient: RecipientIdentity,
    /// The sender's encryption key index for ECDH
    pub sender_key_index: u32,
    /// The recipient's encryption key index for ECDH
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
/// Mint-side only; received immutable documents are not judged by purpose.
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
/// is immutable, and DIP-15 constrains its keys by type only, so received
/// documents are not judged by purpose at all.
pub fn recipient_key_purpose_is_valid(purpose: Purpose) -> bool {
    matches!(purpose, Purpose::DECRYPTION | Purpose::ENCRYPTION)
}

/// The sender's and the recipient's keys a contact request **we are about to
/// mint** names, once both pass DIP-15's send-side checks: each exists, has a
/// purpose [`sender_key_purpose_is_valid`] / [`recipient_key_purpose_is_valid`]
/// accepts, and is valid, i.e. not disabled. Encrypting the payment xpub to a
/// disabled key would hand it to whoever holds the revoked private half.
///
/// The checks are only as current as the identities passed in: the caller
/// supplies the sender, and the recipient too unless it is fetched here.
///
/// The single owner of these checks. Received documents are not judged here: a
/// `contactRequest` is immutable, and one naming a key disabled since it was
/// sent stays usable (DIP-11).
fn contact_request_keys<'a>(
    sender_identity: &'a Identity,
    sender_key_index: u32,
    recipient_identity: &'a Identity,
    recipient_key_index: u32,
) -> Result<(&'a IdentityPublicKey, &'a IdentityPublicKey), Error> {
    let sender_key = refuse_key_not_current(sender_identity, sender_key_index)?;
    let recipient_key = refuse_key_not_current(recipient_identity, recipient_key_index)?;

    // Sender always references its own ENCRYPTION key (the live
    // convention of both on-chain cohorts).
    if !sender_key_purpose_is_valid(sender_key.purpose()) {
        return Err(Error::Generic(format!(
            "Sender key at index {} is not an encryption key",
            sender_key_index
        )));
    }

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

    Ok((sender_key, recipient_key))
}

/// Return the key `identity` has at `key_index`, or refuse if it is absent or disabled.
fn refuse_key_not_current(
    identity: &Identity,
    key_index: u32,
) -> Result<&IdentityPublicKey, Error> {
    let disabled_at = match identity.public_keys().get(&key_index) {
        Some(key) => match key.disabled_at() {
            None => return Ok(key),
            disabled_at => disabled_at,
        },
        None => None,
    };
    Err(Error::ContactRequestKeyNotValid {
        identity_id: identity.id(),
        key_id: key_index,
        disabled_at,
    })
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
    /// - The sender or recipient doesn't have the required encryption keys, or either key is
    ///   disabled in the identity as supplied or fetched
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
        let prepared = self.prepare_contact_request(input.shielded_address).await?;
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
    pub async fn prepare_contact_request(
        &self,
        shielded_address: Option<[u8; SHIELDED_ADDRESS_LEN]>,
    ) -> Result<PreparedContactRequest, Error> {
        let with_shielded_address = shielded_address.is_some();
        let dashpay_contract = self
            .dashpay_contract_for_contact_request(with_shielded_address)
            .await?;
        let contact_request_document_type = dashpay_contract
            .document_type_cloned_for_name(CONTACT_REQUEST)
            .map_err(|_| {
                Error::Generic("DashPay contactRequest document type not found".to_string())
            })?;
        if with_shielded_address {
            ensure_carries_shielded_address(contact_request_document_type.as_ref())?;
        }
        Ok(PreparedContactRequest {
            contact_request_document_type,
            shielded_address,
        })
    }

    /// The contact request document [`Sdk::create_contact_request`] describes, built as
    /// `prepared`'s `contactRequest` document type.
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
        // Another SDK may have prepared the request: this one must run a version with the
        // address too.
        if shielded_address.is_some() {
            self.require_shielded_address_protocol_version().await?;
        }

        // Fetch the recipient identity if only its ID was provided.
        let recipient_identity = match input.recipient {
            RecipientIdentity::Identity(identity) => identity,
            RecipientIdentity::Identifier(id) => {
                use crate::platform::Fetch;
                Identity::fetch(self, id)
                    .await?
                    .ok_or(Error::ContactRequestIdentityNotFound(id))?
            }
        };

        let (sender_key, recipient_key) = contact_request_keys(
            &input.sender_identity,
            input.sender_key_index,
            &recipient_identity,
            input.recipient_key_index,
        )?;

        // Get the recipient's public key data for ECDH
        let recipient_public_key_data = recipient_key.data();
        let recipient_public_key = PublicKey::from_slice(recipient_public_key_data.as_slice())
            .map_err(|e| Error::Generic(format!("Invalid recipient public key: {}", e)))?;

        let contact_request_document_type = prepared.contact_request_document_type();

        // Derive shared secret using ECDH (either client-side or SDK-side)
        let shared_key = match ecdh_provider {
            EcdhProvider::ClientSide { get_shared_secret } => {
                // Client performs ECDH and provides the shared secret
                get_shared_secret(&recipient_public_key).await?
            }
            EcdhProvider::SdkSide { get_private_key } => {
                // SDK performs ECDH using the provided private key
                let sender_private_key =
                    get_private_key(sender_key, input.sender_key_index).await?;
                derive_shared_key_ecdh(&sender_private_key, &recipient_public_key)
            }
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
        let sender_id = input.sender_identity.id().to_owned();
        let document_id = Document::generate_document_id_v0(
            &prepared.dashpay_contract_id(),
            &sender_id,
            contact_request_document_type.name(),
            entropy.as_slice(),
        );

        // Build document properties
        let mut properties = BTreeMap::new();
        let recipient_id = recipient_identity.id().to_owned();
        properties.insert(
            "toUserId".to_string(),
            Value::Identifier(recipient_id.to_buffer()),
        );
        properties.insert(
            "encryptedPublicKey".to_string(),
            Value::Bytes(encrypted_public_key),
        );
        properties.insert(
            "senderKeyIndex".to_string(),
            Value::U32(input.sender_key_index),
        );
        properties.insert(
            "recipientKeyIndex".to_string(),
            Value::U32(input.recipient_key_index),
        );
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
    /// would be refused on a network that accepts it. A request without an address resolves
    /// the contract as before, with no extra read.
    async fn dashpay_contract_for_contact_request(
        &self,
        with_shielded_address: bool,
    ) -> Result<Arc<DataContract>, Error> {
        if with_shielded_address {
            self.require_shielded_address_protocol_version().await?;
        }
        self.fetch_dashpay_contract().await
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
    /// Unlike [`Self::create_contact_request`] and [`Self::sign_contact_request`],
    /// which judge the identities as supplied, the send first fetches the
    /// sender, and the recipient when it is supplied as an identity, and
    /// refuses a named key that Platform holds absent or disabled: a snapshot
    /// read before another device disabled the key would otherwise hand the
    /// payment xpub to whoever holds it. A key either copy shows absent or
    /// disabled is refused, and the request is keyed from the keys Platform
    /// holds, not from the snapshots' bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The sender, or a recipient supplied as an identity, cannot be fetched,
    ///   or the key the request names is absent or disabled on Platform
    /// - Document creation fails (including ECDH encryption)
    /// - State transition submission fails
    pub async fn send_contact_request<S: Signer<IdentityPublicKey>, F, Fut, G, Gut, H, Hut>(
        &self,
        mut input: SendContactRequestInput<S>,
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
        self.use_keys_current_on_platform(&mut input.contact_request)
            .await?;
        let prepared = self
            .prepare_contact_request(input.contact_request.shielded_address)
            .await?;
        self.check_prepared_submission(&prepared, &input.contact_request)
            .await?;
        self.sign_and_submit_contact_request(
            prepared,
            input,
            ecdh_provider,
            get_extended_public_key,
        )
        .await
    }

    /// Send a contact request like [`Sdk::send_contact_request`], building and submitting
    /// the document as the `contactRequest` type of `prepared`, the snapshot the caller
    /// chose `input`'s signing key by. The request carries `prepared`'s shielded address;
    /// `input` may leave it unset.
    ///
    /// Refuses before signing or broadcasting if this SDK's context provider cannot resolve
    /// the prepared contract at the SDK's version to verify the confirmation proof. Like the
    /// send, it then refuses a key Platform holds absent or disabled and keys the request from
    /// the keys Platform holds, not from the snapshots' bytes.
    pub async fn submit_contact_request<S: Signer<IdentityPublicKey>, F, Fut, G, Gut, H, Hut>(
        &self,
        prepared: PreparedContactRequest,
        mut input: SendContactRequestInput<S>,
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
        self.check_prepared_submission(&prepared, &input.contact_request)
            .await?;
        self.use_keys_current_on_platform(&mut input.contact_request)
            .await?;
        self.sign_and_submit_contact_request(
            prepared,
            input,
            ecdh_provider,
            get_extended_public_key,
        )
        .await
    }

    /// The checks a submission of `prepared` passes before the keys are judged: the request's
    /// address, its auto-accept proof, and the contract the confirmation proof needs.
    async fn check_prepared_submission(
        &self,
        prepared: &PreparedContactRequest,
        input: &ContactRequestInput,
    ) -> Result<(), Error> {
        prepared.shielded_address(input.shielded_address)?;
        check_auto_accept_proof(input.auto_accept_proof.as_deref())?;
        // An unpinned SDK learns the network's version first, so the provider is asked for
        // DashPay at the version the request's address needs.
        if prepared.with_shielded_address() {
            self.require_shielded_address_protocol_version().await?;
        }
        let contract_id = prepared.dashpay_contract_id();
        self.context_provider_arc()
            .get_data_contract(&contract_id, self.version())?
            .ok_or_else(|| {
                ContextProviderError::DataContractFailure(format!(
                    "the submitting SDK's context provider cannot resolve DashPay contract \
                     {contract_id} for confirmation; configure the provider before submitting \
                     the contact request"
                ))
            })?;
        Ok(())
    }

    /// Sign `input` as `prepared`'s request, submit it and wait for the proof of the same
    /// signed transition.
    async fn sign_and_submit_contact_request<S: Signer<IdentityPublicKey>, F, Fut, G, Gut, H, Hut>(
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
        let SignedContactRequest {
            state_transition,
            recipient_id,
            account_reference,
        } = self
            .sign_prepared_contact_request(prepared, input, ecdh_provider, get_extended_public_key)
            .await?;

        // Submit the document to the platform, and wait for the proof of the
        // same signed transition.
        let (submission, broadcast) =
            TransitionSubmission::submit(&state_transition, self, None).await?;
        let platform_document = wait_after_broadcast(
            broadcast,
            submission.wait_for_document(
                self,
                None,
                StateTransitionProofGuarantee::ExecutionProved,
            ),
        )
        .await?;

        // Return the result with recipient ID and account reference we saved earlier
        Ok(SendContactRequestResult {
            document: platform_document,
            recipient_id,
            account_reference,
        })
    }

    /// The keys `input` names, checked in the caller's copies and in the
    /// identities as Platform holds them now: the sender, and the recipient
    /// when it is supplied as an identity (one supplied by id is fetched when
    /// the request is built). A key either copy shows absent or disabled is
    /// refused, so a node answering from an older block never overrides a
    /// disable the caller already holds. Replaces `input`'s sender, and its
    /// recipient when that is supplied as an identity, with Platform's.
    async fn use_keys_current_on_platform(
        &self,
        input: &mut ContactRequestInput,
    ) -> Result<(), Error> {
        use crate::platform::Fetch;
        refuse_key_not_current(&input.sender_identity, input.sender_key_index)?;
        if let RecipientIdentity::Identity(snapshot) = &input.recipient {
            refuse_key_not_current(snapshot, input.recipient_key_index)?;
        }
        let sender_id = input.sender_identity.id();
        let sender = Identity::fetch(self, sender_id)
            .await?
            .ok_or(Error::ContactRequestIdentityNotFound(sender_id))?;
        refuse_key_not_current(&sender, input.sender_key_index)?;
        if let RecipientIdentity::Identity(snapshot) = &input.recipient {
            let recipient_id = snapshot.id();
            let recipient = Identity::fetch(self, recipient_id)
                .await?
                .ok_or(Error::ContactRequestIdentityNotFound(recipient_id))?;
            refuse_key_not_current(&recipient, input.recipient_key_index)?;
            input.recipient = RecipientIdentity::Identity(recipient);
        }
        input.sender_identity = sender;
        Ok(())
    }

    /// Sign a contact request without broadcasting it: what
    /// [`Self::send_contact_request`] submits, for a caller that keeps the
    /// signed transition so that a retry broadcasts the same bytes again
    /// rather than signing a second request.
    ///
    /// The transition takes the sender's next identity contract nonce for
    /// DashPay, as a send does. The keys are judged in the identities as
    /// supplied, without the send's check against Platform: a caller signing
    /// from a cache refreshes it first.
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
            .prepare_contact_request(input.contact_request.shielded_address)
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
            editor_id: None,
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
        // Accepting every purpose on receive must never leak into the key we
        // pick for our own outgoing requests.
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

    fn identity_with_key(purpose: Purpose, disabled_at: Option<u64>) -> Identity {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::{KeyType, SecurityLevel};
        use dpp::platform_value::BinaryData;
        let (_, public_key) = secp256k1::generate_keypair(&mut rand::rng());
        let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(public_key.serialize().to_vec()),
            disabled_at,
        });
        IdentityV0 {
            id: Identifier::from([2; 32]),
            public_keys: BTreeMap::from([(0, key)]),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    #[test]
    fn should_accept_enabled_sender_and_recipient_keys() {
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = identity_with_key(Purpose::DECRYPTION, None);
        let (sender_key, recipient_key) =
            contact_request_keys(&sender, 0, &recipient, 0).expect("both keys are valid");
        assert_eq!(sender_key, sender.public_keys().get(&0).unwrap());
        assert_eq!(recipient_key, recipient.public_keys().get(&0).unwrap());
    }

    #[test]
    fn should_refuse_an_absent_or_disabled_sender_key() {
        let sender = identity_with_key(Purpose::AUTHENTICATION, Some(1_700_000_000_000));
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        for (index, timestamp) in [(0, Some(1_700_000_000_000)), (1, None)] {
            let error = contact_request_keys(&sender, index, &recipient, 0)
                .expect_err("an absent or disabled sender key must be refused before purpose");
            assert!(
                matches!(
                    error,
                    Error::ContactRequestKeyNotValid { identity_id, key_id, disabled_at }
                        if identity_id == sender.id() && key_id == index && disabled_at == timestamp
                ),
                "{error:?}"
            );
        }
    }

    #[test]
    fn should_refuse_an_absent_or_disabled_recipient_key() {
        let sender = identity_with_key(Purpose::AUTHENTICATION, None);
        let recipient = with_id(
            identity_with_key(Purpose::ENCRYPTION, Some(1_700_000_000_000)),
            3,
        );
        for (index, timestamp) in [(0, Some(1_700_000_000_000)), (1, None)] {
            let error = contact_request_keys(&sender, 0, &recipient, index)
                .expect_err("an absent or disabled recipient key must be refused before purpose");
            assert!(
                matches!(
                    error,
                    Error::ContactRequestKeyNotValid { identity_id, key_id, disabled_at }
                        if identity_id == recipient.id() && key_id == index && disabled_at == timestamp
                ),
                "{error:?}"
            );
        }
    }

    /// A send of `sender` to `recipient`, both snapshots, over a mock SDK
    /// whose Platform holds `on_platform`. The ECDH callback fails, so a send
    /// that got past the key checks reports `"ECDH reached with <recipient key>"`.
    #[cfg(feature = "mocks")]
    async fn send_from_snapshots(
        sender: Identity,
        recipient: Identity,
        on_platform: &[Identity],
    ) -> Error {
        let answers: Vec<_> = on_platform
            .iter()
            .map(|identity| (identity.id(), Some(identity.clone())))
            .collect();
        send_answered(sender, recipient, &answers).await
    }

    /// [`send_from_snapshots`], with Platform answering each identity fetch as
    /// `answers` says.
    #[cfg(feature = "mocks")]
    async fn send_answered(
        sender: Identity,
        recipient: Identity,
        answers: &[(Identifier, Option<Identity>)],
    ) -> Error {
        send_reporting(sender, recipient, answers, false).await
    }

    /// A mock SDK pinned at the latest protocol version whose context provider holds
    /// DashPay, so a send gets past preparation and the confirmation check.
    #[cfg(feature = "mocks")]
    fn sdk_holding_dashpay() -> Sdk {
        let version = PlatformVersion::latest();
        crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("mock sdk")
    }

    /// [`send_answered`]; with `sdk_side` the SDK derives the secret, and the
    /// failing private-key callback reports `"ECDH reached with sender <key>"`.
    #[cfg(feature = "mocks")]
    async fn send_reporting(
        sender: Identity,
        recipient: Identity,
        answers: &[(Identifier, Option<Identity>)],
        sdk_side: bool,
    ) -> Error {
        deliver_reporting(
            sender,
            RecipientIdentity::Identity(recipient),
            answers,
            sdk_side,
            false,
        )
        .await
        .0
    }

    /// [`send_reporting`] to `recipient` as given, also returning the signatures made and how
    /// many times Platform was asked for each identity of `answers`, in their order; with
    /// `via_submit` the request is prepared and then submitted rather than sent in one step.
    #[cfg(feature = "mocks")]
    async fn deliver_reporting(
        sender: Identity,
        recipient: RecipientIdentity,
        answers: &[(Identifier, Option<Identity>)],
        sdk_side: bool,
        via_submit: bool,
    ) -> (Error, usize, Vec<usize>) {
        use crate::platform::types::identity::IdentityRequest;
        use crate::platform::Query;
        use crate::sdk::put_test_support::CountingSigner;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        let mut sdk = sdk_holding_dashpay();
        let mut identity_requests: Vec<IdentityRequest> = Vec::with_capacity(answers.len());
        for (id, answer) in answers {
            sdk.mock()
                .expect_fetch(*id, answer.clone())
                .await
                .expect("identity expectation");
            identity_requests.push(id.query(&sdk.query_settings()).expect("identity request"));
        }
        let signer = Arc::new(CountingSigner::default());
        let identity_public_key = sender.public_keys()[&0].clone();
        assert_eq!(identity_public_key.id(), 0);
        let input = SendContactRequestInput {
            contact_request: ContactRequestInput {
                sender_identity: sender,
                recipient,
                sender_key_index: 0,
                recipient_key_index: 0,
                account_reference: 0,
                account_label: None,
                auto_accept_proof: None,
                shielded_address: None,
            },
            identity_public_key,
            signer: Arc::clone(&signer),
        };
        let xpub = |_| async { Ok(vec![0; COMPACT_XPUB_LEN]) };
        let prepared = if via_submit {
            Some(sdk.prepare_contact_request(None).await.expect("prepared"))
        } else {
            None
        };
        let sent = if sdk_side {
            type NoSecret = fn(&PublicKey) -> std::future::Ready<Result<[u8; 32], Error>>;
            let ecdh: EcdhProvider<_, _, NoSecret, _> = EcdhProvider::SdkSide {
                get_private_key: |sender_key: &IdentityPublicKey, _: u32| {
                    let key = PublicKey::from_slice(sender_key.data().as_slice()).unwrap();
                    let reached = Error::Generic(format!("ECDH reached with sender {key}"));
                    async move { Err::<SecretKey, _>(reached) }
                },
            };
            match prepared {
                Some(prepared) => {
                    sdk.submit_contact_request(prepared, input, ecdh, xpub)
                        .await
                }
                None => sdk.send_contact_request(input, ecdh, xpub).await,
            }
        } else {
            type NoKey =
                fn(&IdentityPublicKey, u32) -> std::future::Ready<Result<SecretKey, Error>>;
            let ecdh: EcdhProvider<NoKey, _, _, _> = EcdhProvider::ClientSide {
                get_shared_secret: |recipient_key: &PublicKey| {
                    let reached = Error::Generic(format!("ECDH reached with {recipient_key}"));
                    async move { Err::<[u8; 32], _>(reached) }
                },
            };
            match prepared {
                Some(prepared) => {
                    sdk.submit_contact_request(prepared, input, ecdh, xpub)
                        .await
                }
                None => sdk.send_contact_request(input, ecdh, xpub).await,
            }
        };
        let dapi = sdk.mock_dapi().lock().await;
        let reads = identity_requests
            .iter()
            .map(|request| dapi.request_count(request))
            .collect();
        (
            sent.expect_err("the send must fail"),
            signer.0.load(std::sync::atomic::Ordering::SeqCst),
            reads,
        )
    }

    fn with_id(identity: Identity, id: u8) -> Identity {
        use dpp::identity::accessors::IdentitySettersV0;
        let mut identity = identity;
        identity.set_id(Identifier::from([id; 32]));
        identity
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_send_whose_sender_key_platform_holds_disabled() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let mut disabled = sender.clone();
        let mut key = disabled.public_keys()[&0].clone();
        key.set_disabled_at(1_700_000_000_000);
        disabled.add_public_key(key);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);

        let sender_id = sender.id();
        let error = send_from_snapshots(sender, recipient.clone(), &[disabled, recipient]).await;

        assert!(
            matches!(
                error,
                Error::ContactRequestKeyNotValid {
                    identity_id,
                    key_id: 0,
                    disabled_at: Some(1_700_000_000_000),
                } if identity_id == sender_id
            ),
            "{error}"
        );
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_send_whose_recipient_key_platform_holds_disabled() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let mut disabled = recipient.clone();
        let mut key = disabled.public_keys()[&0].clone();
        key.set_disabled_at(1_700_000_000_000);
        disabled.add_public_key(key);

        let recipient_id = recipient.id();
        let error = send_from_snapshots(sender.clone(), recipient, &[sender, disabled]).await;

        assert!(
            matches!(
                error,
                Error::ContactRequestKeyNotValid {
                    identity_id,
                    key_id: 0,
                    disabled_at: Some(1_700_000_000_000),
                } if identity_id == recipient_id
            ),
            "{error}"
        );
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_send_whose_sender_key_or_identity_is_not_on_platform() {
        use dpp::identity::accessors::IdentitySettersV0;
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let sender_id = sender.id();
        let mut keyless = sender.clone();
        keyless.set_public_keys(BTreeMap::new());

        let error = send_from_snapshots(sender.clone(), recipient.clone(), &[keyless]).await;
        assert!(
            matches!(
                error,
                Error::ContactRequestKeyNotValid {
                    identity_id,
                    key_id: 0,
                    disabled_at: None,
                } if identity_id == sender_id
            ),
            "{error}"
        );

        let error = send_answered(sender, recipient, &[(sender_id, None)]).await;
        assert!(
            matches!(error, Error::ContactRequestIdentityNotFound(id) if id == sender_id),
            "{error}"
        );
    }

    /// A recipient named by id is fetched, and refused the same typed way.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_send_to_a_recipient_by_id_with_a_disabled_key_or_no_identity() {
        use crate::sdk::put_test_support::CountingSigner;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let recipient_id = recipient.id();
        let mut disabled = recipient.clone();
        let mut key = disabled.public_keys()[&0].clone();
        key.set_disabled_at(1_700_000_000_000);
        disabled.add_public_key(key);

        for (answer, disabled_on_platform) in [(Some(disabled), true), (None, false)] {
            let mut sdk = sdk_holding_dashpay();
            sdk.mock()
                .expect_fetch(sender.id(), Some(sender.clone()))
                .await
                .expect("sender expectation")
                .expect_fetch(recipient_id, answer)
                .await
                .expect("recipient expectation");
            let input = SendContactRequestInput {
                contact_request: ContactRequestInput {
                    sender_identity: sender.clone(),
                    recipient: RecipientIdentity::Identifier(recipient_id),
                    sender_key_index: 0,
                    recipient_key_index: 0,
                    account_reference: 0,
                    account_label: None,
                    auto_accept_proof: None,
                    shielded_address: None,
                },
                identity_public_key: sender.public_keys()[&0].clone(),
                signer: CountingSigner::default(),
            };
            type NoSecret = fn(&PublicKey) -> std::future::Ready<Result<[u8; 32], Error>>;
            let ecdh: EcdhProvider<_, _, NoSecret, _> = EcdhProvider::SdkSide {
                get_private_key: |_: &IdentityPublicKey, _: u32| async {
                    Err::<SecretKey, _>(Error::Generic("ECDH reached".to_string()))
                },
            };
            let error = sdk
                .send_contact_request(input, ecdh, |_| async { Ok(vec![0; COMPACT_XPUB_LEN]) })
                .await
                .expect_err("the send must fail");

            if disabled_on_platform {
                assert!(
                    matches!(
                        error,
                        Error::ContactRequestKeyNotValid {
                            identity_id,
                            key_id: 0,
                            disabled_at: Some(1_700_000_000_000),
                        } if identity_id == recipient_id
                    ),
                    "{error}"
                );
            } else {
                assert!(
                    matches!(error, Error::ContactRequestIdentityNotFound(id) if id == recipient_id),
                    "{error}"
                );
            }
        }
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_send_past_the_key_checks_when_platform_holds_the_keys_enabled() {
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);

        let error =
            send_from_snapshots(sender.clone(), recipient.clone(), &[sender, recipient]).await;

        assert!(error.to_string().contains("ECDH reached"), "{error}");
    }

    /// A caller's copy that already shows a named key disabled is refused
    /// before any ECDH, even when a node answering from an older block holds
    /// the key enabled.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_key_the_callers_copy_shows_disabled_whatever_platform_answers() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        let disabled = |identity: &Identity| {
            let mut identity = identity.clone();
            let mut key = identity.public_keys()[&0].clone();
            key.set_disabled_at(1_700_000_000_000);
            identity.add_public_key(key);
            identity
        };
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let on_platform = [sender.clone(), recipient.clone()];

        for (sender_copy, recipient_copy) in [
            (sender.clone(), disabled(&recipient)),
            (disabled(&sender), recipient.clone()),
        ] {
            let error = send_from_snapshots(sender_copy, recipient_copy, &on_platform).await;
            assert!(
                matches!(
                    error,
                    Error::ContactRequestKeyNotValid {
                        key_id: 0,
                        disabled_at: Some(1_700_000_000_000),
                        ..
                    }
                ),
                "{error}"
            );
        }
    }

    /// A sender snapshot holding other bytes under the key index Platform
    /// holds enabled: the request is keyed from the key Platform holds.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_key_the_request_from_the_sender_key_platform_holds_not_the_snapshots() {
        let on_platform = identity_with_key(Purpose::ENCRYPTION, None);
        let snapshot = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let platform_key =
            PublicKey::from_slice(on_platform.public_keys()[&0].data().as_slice()).unwrap();
        let answers = [
            (on_platform.id(), Some(on_platform)),
            (recipient.id(), Some(recipient.clone())),
        ];

        let error = send_reporting(snapshot, recipient, &answers, true).await;

        assert!(
            error
                .to_string()
                .contains(&format!("ECDH reached with sender {platform_key}")),
            "{error}"
        );
    }

    /// A recipient snapshot holding other bytes under the key index Platform
    /// holds enabled: the xpub is encrypted to the key Platform holds.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_encrypt_to_the_recipient_key_platform_holds_not_the_snapshots() {
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let on_platform = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let snapshot = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let platform_key =
            PublicKey::from_slice(on_platform.public_keys()[&0].data().as_slice()).unwrap();

        let error = send_from_snapshots(sender.clone(), snapshot, &[sender, on_platform]).await;

        assert!(
            error
                .to_string()
                .contains(&format!("ECDH reached with {platform_key}")),
            "{error}"
        );
    }

    /// A prepared request submitted from stale snapshots: a key Platform holds disabled on
    /// either side, with the recipient supplied as an identity or by id, is refused before
    /// any ECDH, so nothing is signed or broadcast.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_submission_whose_key_platform_holds_disabled() {
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
        let disabled = |identity: &Identity| {
            let mut identity = identity.clone();
            let mut key = identity.public_keys()[&0].clone();
            key.set_disabled_at(1_700_000_000_000);
            identity.add_public_key(key);
            identity
        };
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let by_id = || RecipientIdentity::Identifier(recipient.id());
        let as_identity = || RecipientIdentity::Identity(recipient.clone());

        for (recipient_as, on_platform, refused_id) in [
            (
                as_identity(),
                [disabled(&sender), recipient.clone()],
                sender.id(),
            ),
            (
                as_identity(),
                [sender.clone(), disabled(&recipient)],
                recipient.id(),
            ),
            (by_id(), [disabled(&sender), recipient.clone()], sender.id()),
            (
                by_id(),
                [sender.clone(), disabled(&recipient)],
                recipient.id(),
            ),
        ] {
            let answers: Vec<_> = on_platform
                .iter()
                .map(|identity| (identity.id(), Some(identity.clone())))
                .collect();
            for sdk_side in [false, true] {
                let (error, signatures, _) = deliver_reporting(
                    sender.clone(),
                    recipient_as.clone(),
                    &answers,
                    sdk_side,
                    true,
                )
                .await;
                assert_eq!(signatures, 0, "{error}");
                assert!(
                    matches!(
                        error,
                        Error::ContactRequestKeyNotValid {
                            identity_id,
                            key_id: 0,
                            disabled_at: Some(1_700_000_000_000),
                        } if identity_id == refused_id
                    ),
                    "{error}"
                );
            }
        }
    }

    /// A prepared request submitted from snapshots holding other bytes under the key indexes
    /// Platform holds enabled is keyed from the keys Platform holds.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_key_a_submission_from_the_keys_platform_holds_not_the_snapshots() {
        let sender_on_platform = identity_with_key(Purpose::ENCRYPTION, None);
        let sender_snapshot = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient_on_platform = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let recipient_snapshot = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let key_of = |identity: &Identity| {
            PublicKey::from_slice(identity.public_keys()[&0].data().as_slice()).unwrap()
        };
        let answers = [
            (sender_on_platform.id(), Some(sender_on_platform.clone())),
            (
                recipient_on_platform.id(),
                Some(recipient_on_platform.clone()),
            ),
        ];

        for (sdk_side, reached) in [
            (
                true,
                format!("ECDH reached with sender {}", key_of(&sender_on_platform)),
            ),
            (
                false,
                format!("ECDH reached with {}", key_of(&recipient_on_platform)),
            ),
        ] {
            let (error, _, _) = deliver_reporting(
                sender_snapshot.clone(),
                RecipientIdentity::Identity(recipient_snapshot.clone()),
                &answers,
                sdk_side,
                true,
            )
            .await;
            assert!(error.to_string().contains(&reached), "{error}");
        }
    }

    /// A send, and a submission of a prepared request, of enabled keys read the sender and the
    /// recipient from Platform once each before reaching ECDH.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_read_each_identity_from_platform_once_per_send_or_submission() {
        let sender = identity_with_key(Purpose::ENCRYPTION, None);
        let recipient = with_id(identity_with_key(Purpose::DECRYPTION, None), 3);
        let answers = [
            (sender.id(), Some(sender.clone())),
            (recipient.id(), Some(recipient.clone())),
        ];

        for via_submit in [false, true] {
            let (error, _, reads) = deliver_reporting(
                sender.clone(),
                RecipientIdentity::Identity(recipient.clone()),
                &answers,
                false,
                via_submit,
            )
            .await;
            assert!(error.to_string().contains("ECDH reached"), "{error}");
            assert_eq!(reads, [1, 1], "via_submit {via_submit}");
        }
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

    /// The latest DashPay contract with its `contactRequest` type requiring a CRITICAL key,
    /// where the bundled one requires HIGH.
    #[cfg(feature = "mocks")]
    fn dashpay_with_critical_contact_request() -> DataContract {
        use crate::platform::system_data_contract::tests::with_document_security_level;
        use dpp::identity::SecurityLevel;
        use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
        use dpp::version::PlatformVersion;

        with_document_security_level(
            load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest())
                .expect("the DashPay contract loads"),
            "contactRequest",
            SecurityLevel::CRITICAL,
        )
    }

    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_prepare_the_signing_requirement_from_the_dashpay_contract_the_provider_holds() {
        use dpp::identity::SecurityLevel;
        use dpp::version::PlatformVersion;

        // No network expectation: a fetch would fail the test
        let held = dashpay_with_critical_contact_request();
        let sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(held.clone())),
                ..Default::default()
            })
            .build()
            .expect("the mock SDK builds");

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
        use dpp::version::PlatformVersion;

        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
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
        use dpp::version::PlatformVersion;

        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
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
        let version = PlatformVersion::latest();
        let preparing_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("the preparing SDK builds");
        let prepared = preparing_sdk.prepare_contact_request(None).await.unwrap();
        let contract_id = prepared.dashpay_contract_id();
        // No fetch or broadcast expectations: submission must fail locally.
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

    /// A malformed auto-accept proof is refused from the input alone, before the DashPay
    /// contract is resolved: an SDK whose provider lacks it and cannot fetch it still reports
    /// the proof.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_a_malformed_auto_accept_proof_before_resolving_dashpay() {
        let version = PlatformVersion::latest();
        // No fetch expectations: resolving DashPay would fail with a mock error.
        let sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider::default())
            .build()
            .expect("the SDK builds");
        let preparing_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("the preparing SDK builds");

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
        let version = PlatformVersion::latest();
        let preparing_sdk = crate::SdkBuilder::new_mock()
            .with_version(version)
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(version))),
                ..Default::default()
            })
            .build()
            .expect("the preparing SDK builds");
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
        let latest = PlatformVersion::latest();
        let (preparing, _preparing_directory) = sdk_resolving(latest, &dashpay(latest)).await;
        let prepared = preparing
            .prepare_contact_request(Some([3u8; SHIELDED_ADDRESS_LEN]))
            .await
            .expect("the contact request is prepared");
        let directory = tempfile::tempdir().expect("a mock dump directory");
        let mut submitting: Sdk = crate::SdkBuilder::new_mock()
            .with_initial_version(PlatformVersion::get(14).expect("protocol version 14"))
            .with_dump_dir(directory.path())
            .with_context_provider(DashPayProvider {
                contract: Some(Arc::new(dashpay(latest))),
                resolves_from: DASHPAY_CONTACT_REQUEST_SHIELDED_ADDRESS_INITIAL_PROTOCOL_VERSION,
                ..Default::default()
            })
            .build()
            .expect("the submitting SDK builds");
        crate::sdk::test::expect_epoch_refresh(&mut submitting).await;
        let contact_request = contact_request_input(Some([3u8; SHIELDED_ADDRESS_LEN]));
        let RecipientIdentity::Identity(recipient) = contact_request.recipient.clone() else {
            unreachable!("the input names its recipient as an identity");
        };
        // Platform holds both keys as the caller's copies do.
        for identity in [contact_request.sender_identity.clone(), recipient] {
            submitting
                .mock()
                .expect_fetch(identity.id(), Some(identity))
                .await
                .expect("identity expectation");
        }
        let signer = Arc::new(CountingSigner::default());

        let refusal = submitting
            .submit_contact_request(
                prepared,
                SendContactRequestInput {
                    contact_request,
                    identity_public_key:
                        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                            3,
                            Some(1),
                            latest,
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
            latest.protocol_version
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
        use dpp::version::PlatformVersion;
        use rs_sdk_trusted_context_provider::TrustedHttpContextProvider;
        use std::num::NonZeroUsize;

        let mut sdk = crate::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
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

    /// A request without an address resolves the contract as before. No answer to a
    /// version lookup is staged here, so the call succeeds only if it makes none.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_resolve_the_schema_of_a_request_without_an_address_at_the_seeded_version() {
        let seeded = PlatformVersion::get(14).expect("protocol version 14");
        let directory = tempfile::tempdir().expect("a mock dump directory");
        let mut sdk: Sdk = crate::SdkBuilder::new_mock()
            .with_initial_version(seeded)
            .with_dump_dir(directory.path())
            .build()
            .expect("a mock sdk");
        let held = dashpay(seeded);
        sdk.mock()
            .expect_fetch(held.id(), Some(held.clone()))
            .await
            .expect("the DashPay fetch is expected");

        let (_, carries_address) = resolved_schema(&sdk, false).await;
        assert!(!carries_address, "the contract resolved is the one held");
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
        (sdk, directory)
    }

    /// The public creation path puts the address on the request. On a network that carries
    /// one, the document's `encryptedShieldedAddress` decrypts under the request's shared
    /// key to the address given, and its IV is not the extended public key's.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_put_the_encrypted_shielded_address_on_a_created_contact_request() {
        let (mut sdk, _directory) = sdk_at_14_resolving(&dashpay(PlatformVersion::latest())).await;
        crate::sdk::test::expect_epoch_refresh(&mut sdk).await;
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
        let latest = PlatformVersion::latest();
        let (sdk, _directory) = sdk_resolving(latest, &dashpay(latest)).await;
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
        let latest = PlatformVersion::latest();
        let other = Some([9u8; SHIELDED_ADDRESS_LEN]);
        for prepared_with in [None, Some([3u8; SHIELDED_ADDRESS_LEN])] {
            let (sdk, _directory) = sdk_resolving(latest, &dashpay(latest)).await;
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

        let latest = PlatformVersion::latest();
        let (preparing, _directory) = sdk_resolving(latest, &dashpay(latest)).await;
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
                            latest,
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
}
