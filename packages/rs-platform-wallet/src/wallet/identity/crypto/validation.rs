//! Validation of DashPay contact requests, before one is sent and when one was received.

use dash_sdk::platform::dashpay::{
    recipient_key_purpose_is_acceptable_on_receive, sender_key_purpose_is_acceptable_on_receive,
};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, KeyType};

/// Result of validating a contact request.
#[derive(Debug, Clone)]
pub struct ContactRequestValidation {
    /// Whether the contact request may be sent, or opened when it was received.
    pub is_valid: bool,
    /// Errors that prevent it.
    pub errors: Vec<String>,
    /// Non-fatal warnings the caller may want to surface.
    pub warnings: Vec<String>,
    /// `true` when a key-PURPOSE mismatch was seen (e.g. a legacy 2024 doc
    /// referencing an AUTHENTICATION key).
    ///
    /// This classification is load-bearing for the sync sweep / accept paths:
    /// a purpose mismatch must NOT mark the payment channel
    /// **permanently** broken — on-chain history demonstrably contains
    /// nonconforming-but-honest documents, and our acceptance policy (not the
    /// immutable request) is what might change. A purpose-only failure is a
    /// non-permanent skip (log + retry next sweep); a key-TYPE failure stays
    /// permanent.
    pub purpose_mismatch: bool,
    /// `true` when at least one *non-purpose* hard error was recorded (a wrong key type, or, for
    /// a request about to be sent, a disabled key). Distinguishes "purpose mismatch is the sole cause" (downgradable to a skip)
    /// from "purpose mismatch plus a genuinely permanent fault" (must stay permanent). See
    /// [`is_purpose_only`](Self::is_purpose_only).
    pub hard_error: bool,
}

impl Default for ContactRequestValidation {
    fn default() -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            warnings: Vec::new(),
            purpose_mismatch: false,
            hard_error: false,
        }
    }
}

impl ContactRequestValidation {
    /// Create a new, initially-valid validation result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a hard (non-purpose) error: sets `is_valid = false` AND flags `hard_error` so a
    /// co-occurring purpose mismatch can't downgrade this genuinely-permanent fault to a skip.
    pub fn add_error(&mut self, error: String) {
        self.errors.push(error);
        self.is_valid = false;
        self.hard_error = true;
    }

    /// Add an ABSENT-KEY error: the referenced key id does not exist on the
    /// identity *today*.
    pub fn add_absent_key_error(&mut self, error: String) {
        self.errors.push(error);
        self.is_valid = false;
    }

    /// Add a key-PURPOSE error: sets `is_valid = false` AND flags `purpose_mismatch` so callers can
    /// downgrade a *purpose-only* failure to a non-permanent skip rather than a permanent
    /// broken-channel mark. Does NOT set `hard_error`.
    pub fn add_purpose_error(&mut self, error: String) {
        self.errors.push(error);
        self.is_valid = false;
        self.purpose_mismatch = true;
    }

    /// Add a non-fatal warning.
    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
    }

    /// Whether the *sole* cause of invalidity is a key-purpose mismatch — the only case that may be
    /// downgraded to a non-permanent skip. A purpose mismatch that co-occurs with a hard error
    /// (a wrong key type) is NOT purpose-only and must stay permanent.
    pub fn is_purpose_only(&self) -> bool {
        self.purpose_mismatch && !self.hard_error
    }

    /// Whether this failure can never resolve on its own — the only kind that
    /// may permanently break a contact's payment channel.
    pub fn is_permanent(&self) -> bool {
        self.hard_error
    }

    /// Merge another validation result into this one.
    pub fn merge(&mut self, other: ContactRequestValidation) {
        self.errors.extend(other.errors);
        self.warnings.extend(other.warnings);
        if !other.is_valid {
            self.is_valid = false;
        }
        if other.purpose_mismatch {
            self.purpose_mismatch = true;
        }
        if other.hard_error {
            self.hard_error = true;
        }
    }
}

/// Validate a contact request against the verified on-chain envelope.
///
/// Consensus enforces neither purpose nor boundedness on `senderKeyIndex` / `recipientKeyIndex`,
/// and a `contactRequest` document is immutable — so this validator is *liberal on receive* by
/// necessity. Rejecting a document is not a retry, it is a permanent sentence on a contact
/// relationship the user cannot renegotiate. What it keeps strict is what actually carries weight:
/// the ECDSA key-*type* gate (ECDH needs the full secp256k1 key). Only a request about to be sent
/// must also name enabled keys.
///
/// Three live cohorts are known:
/// - **Newest** — bound `ENCRYPTION(sender)` / `DECRYPTION(recipient)`, our
///   original convention.
/// - **Mobile** — an unbound `ENCRYPTION` key for BOTH indices; these
///   identities carry no DECRYPTION key at all. (Both of the above come from
///   a 368-document *testnet* census.)
/// - **Legacy Android/dashj** — references the recipient's `AUTHENTICATION`
///   (key ids 0-2) or `TRANSFER` (key id 3) key, sometimes pairing it with an
///   `AUTHENTICATION` sender key. Absent from the testnet census and
///   discovered only from **mainnet** device logs (2026-08): 27 of one
///   wallet's 29 contacts, every one of them established before the iOS
///   client existed. Under the previous, testnet-calibrated policy all 27
///   were permanently unpayable.
///
/// # Checks performed
///
/// **Sender key:**
/// - Key at `sender_key_index` exists on the sender identity.
/// - Key type is `ECDSA_SECP256K1` (required for ECDH).
/// - Key purpose is `ENCRYPTION` or `AUTHENTICATION` (bound or unbound) —
///   anything else is flagged as a `purpose_mismatch` (non-permanent).
///
/// **Recipient key (our key):**
/// - Key at `recipient_key_index` exists on the recipient identity.
/// - Key type is compatible (`ECDSA_SECP256K1` or `ECDSA_HASH160`).
/// - Key purpose is `DECRYPTION`, `ENCRYPTION`, `AUTHENTICATION` or
///   `TRANSFER` — the node-operational purposes (`SYSTEM`, `VOTING`,
///   `OWNER`) are flagged as a `purpose_mismatch`.
///
/// **Both, only before sending:** the key is not disabled.
///
/// The accepted sets live in `dash_sdk::platform::dashpay` as
/// `*_key_purpose_is_acceptable_on_receive`, deliberately separate from the
/// stricter `recipient_key_purpose_is_valid` that governs the requests we
/// *mint*: accepting history is not the same decision as choosing a key for a
/// new document, and only the latter can still practice key separation.
///
/// A failure whose *only* cause is a purpose mismatch sets
/// [`ContactRequestValidation::purpose_mismatch`], signalling callers to skip
/// (and retry) rather than permanently break the channel.
///
/// For a request about to be sent. One already received is held to
/// [`validate_received_contact_request`].
pub fn validate_contact_request(
    sender_identity: &Identity,
    sender_key_index: u32,
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = validate_received_contact_request(
        sender_identity,
        sender_key_index,
        recipient_identity,
        recipient_key_index,
    );
    for (side, identity, index) in [
        ("Sender", sender_identity, sender_key_index),
        ("Recipient", recipient_identity, recipient_key_index),
    ] {
        let disabled_at = identity
            .get_public_key_by_id(index)
            .and_then(|key| key.disabled_at());
        if let Some(disabled_at) = disabled_at {
            validation.add_error(format!(
                "{side} key {index} is disabled (at timestamp {disabled_at})"
            ));
        }
    }
    validation
}

/// [`validate_contact_request`] for a request that was received, which may name a key disabled
/// since: the request was signed by its sender's identity and is still opened with the same keys,
/// so retiring one of them does not end the contact.
pub(crate) fn validate_received_contact_request(
    sender_identity: &Identity,
    sender_key_index: u32,
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = validate_received_sender_key(sender_identity, sender_key_index);
    validation.merge(validate_received_recipient_key(
        recipient_identity,
        recipient_key_index,
    ));
    validation
}

/// The sender's side of [`validate_received_contact_request`].
pub(crate) fn validate_received_sender_key(
    sender_identity: &Identity,
    sender_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();

    match sender_identity.get_public_key_by_id(sender_key_index) {
        Some(key) => {
            if key.key_type() != KeyType::ECDSA_SECP256K1 {
                validation.add_error(format!(
                    "Sender key {} has type {:?}, but ECDSA_SECP256K1 is required for ECDH",
                    sender_key_index,
                    key.key_type(),
                ));
            }

            if !sender_key_purpose_is_acceptable_on_receive(key.purpose()) {
                validation.add_purpose_error(format!(
                    "Sender key {} has purpose {:?}, but ENCRYPTION or AUTHENTICATION is \
                     required for contact requests",
                    sender_key_index,
                    key.purpose(),
                ));
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "Sender key index {} not found on identity {}",
                sender_key_index,
                sender_identity.id(),
            ));
        }
    }

    validation
}

/// The recipient's side of [`validate_received_contact_request`].
pub(crate) fn validate_received_recipient_key(
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();

    match recipient_identity.get_public_key_by_id(recipient_key_index) {
        Some(key) => {
            match key.key_type() {
                KeyType::ECDSA_SECP256K1 => {}
                KeyType::ECDSA_HASH160 => {
                    validation.add_warning(format!(
                        "Recipient key {} is ECDSA_HASH160; full public key is needed for ECDH — \
                         ensure the full key is available",
                        recipient_key_index,
                    ));
                }
                other => {
                    validation.add_error(format!(
                        "Recipient key {} has type {:?}, which is not compatible with ECDH",
                        recipient_key_index, other,
                    ));
                }
            }

            // Four honest cohorts reach this point: the newest references our
            // DECRYPTION key, the mobile population our ENCRYPTION key, and
            // the legacy Android/dashj population our AUTHENTICATION (key ids
            // 0-2) or TRANSFER (key id 3) key. Purpose is not a security
            // boundary here — ECDH is defined over the secp256k1 keypair and
            // DIP-9 indexes the identity-key tree by type and id, never by
            // purpose — so the type gate above is what actually protects the
            // derivation. The node-operational
            // purposes (SYSTEM/VOTING/OWNER) stay out — nothing on chain
            // references them for DashPay — and remain a non-permanent purpose
            // mismatch: skip and retry, never break the channel, so a later
            // evidence-driven widening can still pick those contacts up.
            if !recipient_key_purpose_is_acceptable_on_receive(key.purpose()) {
                validation.add_purpose_error(format!(
                    "Recipient key {} has purpose {:?}, which is not accepted for contact \
                     requests",
                    recipient_key_index,
                    key.purpose(),
                ));
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "Recipient key index {} not found on identity {}",
                recipient_key_index,
                recipient_identity.id(),
            ));
        }
    }

    validation
}

/// Legacy: whether a derived compressed secp256k1 public key binds to the on-chain key data
/// `expected_key_data`, decided from its length alone. Kept unchanged for Rust callers that hold
/// only the derived public key; nothing in the workspace calls it any more, and it is not the
/// rule the wallet applies now.
///
/// `derived_pubkey` is the 33-byte compressed pubkey re-derived at a breadcrumb path
/// (`ExtendedPubKey::from_priv(..).public_key.to_compressed()`). `expected_key_data` is
/// discriminated by length:
///
/// - **33 bytes** (an `ECDSA_SECP256K1` key stored compressed): binds iff the two byte strings
///   are equal;
/// - **20 bytes** (an `ECDSA_HASH160` key): binds iff `ripemd160_sha256` of the compressed
///   pubkey equals them;
/// - **any other length**, including an `ECDSA_SECP256K1` key stored uncompressed (65 bytes),
///   which dpp's ownership checks accept: `false`.
///
/// Migrating, by the on-chain key's type:
///
/// - with the private key, for either type:
///   `KeyType::private_key_matches_public_key_data`, the rule the resolver's binding applies;
/// - with only the public point, for `ECDSA_SECP256K1`:
///   `dpp::identity::identity_public_key::ecdsa_secp256k1_point_matches_key_data`, which also
///   accepts the uncompressed encoding;
/// - with only the public point, for `ECDSA_HASH160`: compare `expected_key_data` with
///   `dpp::util::hash::ripemd160_sha256` of the compressed pubkey, as this function does.
#[deprecated(
    since = "5.2.0",
    note = "decides from the length of `expected_key_data` alone, without the key type, and \
            refuses an uncompressed (65-byte) ECDSA_SECP256K1 key; use \
            `KeyType::private_key_matches_public_key_data` with the private key, or, with the \
            public point, `dpp::identity::identity_public_key::ecdsa_secp256k1_point_matches_key_data` \
            for ECDSA_SECP256K1 and `ripemd160_sha256` of the compressed point for ECDSA_HASH160"
)]
pub fn pubkey_binds_expected_key_data(derived_pubkey: &[u8; 33], expected_key_data: &[u8]) -> bool {
    use dpp::util::hash::ripemd160_sha256;
    match expected_key_data.len() {
        33 => derived_pubkey.as_slice() == expected_key_data,
        20 => ripemd160_sha256(derived_pubkey.as_slice()).as_slice() == expected_key_data,
        _ => false,
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[allow(deprecated)]
mod pubkey_binding_tests {
    use super::*;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};

    fn fixed_scalar_and_compressed_pubkey() -> ([u8; 32], [u8; 33]) {
        use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey as SecretKey;
        let mut scalar = [0u8; 32];
        scalar[31] = 7;
        let sk = SecretKey::from_bytes(&scalar).unwrap();
        let pubkey = sk.public_key().to_compressed();
        (scalar, pubkey)
    }

    #[test]
    fn binds_matching_33_byte_pubkey() {
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        assert!(pubkey_binds_expected_key_data(&pubkey, &pubkey));
    }

    #[test]
    fn rejects_wrong_33_byte_pubkey() {
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        let wrong = [0x02u8; 33];
        assert!(!pubkey_binds_expected_key_data(&pubkey, &wrong));
    }

    #[test]
    fn binds_matching_20_byte_hash() {
        use dpp::util::hash::ripemd160_sha256;
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        let hash = ripemd160_sha256(&pubkey);
        assert!(pubkey_binds_expected_key_data(&pubkey, &hash));
    }

    #[test]
    fn rejects_wrong_20_byte_hash() {
        use dpp::util::hash::ripemd160_sha256;
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        let wrong = ripemd160_sha256(&[0x03u8; 33]);
        assert!(!pubkey_binds_expected_key_data(&pubkey, &wrong));
    }

    #[test]
    fn malformed_expected_length_fails_closed() {
        let (_scalar, pubkey) = fixed_scalar_and_compressed_pubkey();
        assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 32]));
        assert!(!pubkey_binds_expected_key_data(&pubkey, &[0x02u8; 65]));
        assert!(!pubkey_binds_expected_key_data(&pubkey, &[]));
    }

    #[test]
    fn binding_matches_validate_private_key_bytes_for_both_ecdsa_types() {
        use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::util::hash::ripemd160_sha256;

        let network = dashcore::Network::Testnet;
        let (scalar, pubkey) = fixed_scalar_and_compressed_pubkey();

        let secp_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(pubkey.to_vec()),
            disabled_at: None,
        });
        let hash160_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(ripemd160_sha256(&pubkey).to_vec()),
            disabled_at: None,
        });

        for key in [&secp_key, &hash160_key] {
            let expected = key.data().as_slice();
            let scalar_decision = key
                .validate_private_key_bytes(&scalar, network)
                .unwrap_or(false);
            let pubkey_decision = pubkey_binds_expected_key_data(&pubkey, expected);
            assert_eq!(
                scalar_decision,
                pubkey_decision,
                "pubkey-binding diverged from validate_private_key_bytes for {:?}",
                key.key_type()
            );
            assert!(pubkey_decision);
        }
    }
}
