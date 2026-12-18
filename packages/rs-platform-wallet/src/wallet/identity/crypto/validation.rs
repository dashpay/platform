//! Pre-send validation for DashPay contact requests.

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, KeyType};
use std::fmt;

/// The side of a contact request a key index refers to, as named in
/// validation messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContactRequestKeySide {
    /// The identity that sent the request (`senderKeyIndex`).
    Sender,
    /// The identity the request is addressed to (`recipientKeyIndex`).
    Recipient,
}

impl fmt::Display for ContactRequestKeySide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sender => "Sender",
            Self::Recipient => "Recipient",
        })
    }
}

/// Result of validating a contact request before it is sent.
#[derive(Debug, Clone)]
pub struct ContactRequestValidation {
    /// Whether the contact request is valid and safe to send.
    pub is_valid: bool,
    /// Hard errors that prevent the request from being sent.
    pub errors: Vec<String>,
    /// Non-fatal warnings the caller may want to surface.
    pub warnings: Vec<String>,
    /// `true` when at least one permanent error was recorded (a wrong key
    /// type, or a disabled key on the send path). See
    /// [`is_permanent`](Self::is_permanent).
    pub hard_error: bool,
}

impl Default for ContactRequestValidation {
    fn default() -> Self {
        Self {
            is_valid: true,
            errors: Vec::new(),
            warnings: Vec::new(),
            hard_error: false,
        }
    }
}

impl ContactRequestValidation {
    /// Create a new, initially-valid validation result.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a hard (permanent) error: sets `is_valid = false` AND flags
    /// `hard_error`.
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

    /// Add a non-fatal warning.
    pub fn add_warning(&mut self, warning: String) {
        self.warnings.push(warning);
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
        if other.hard_error {
            self.hard_error = true;
        }
    }
}

/// Validate a contact request against the verified on-chain envelope.
///
/// Consensus enforces neither purpose nor boundedness on `senderKeyIndex` /
/// `recipientKeyIndex`, and a `contactRequest` document is immutable — so this
/// validator is *liberal on receive* by necessity. Rejecting a document is not
/// a retry, it is a permanent sentence on a contact relationship the user
/// cannot renegotiate. What it keeps strict is what actually carries weight:
/// the ECDSA key-*type* gate (ECDH needs the full secp256k1 key). A key
/// disabled since the request was sent is only a warning: DIP-11 keeps
/// disabled keys usable for verification, and DIP-15's "valid key" rule
/// binds the sender when minting, which
/// `dash_sdk::Sdk::create_contact_request` enforces for our own requests.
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
/// - A disabled key is a warning.
///
/// **Recipient key (our key):**
/// - Key at `recipient_key_index` exists on the recipient identity.
/// - Key type is compatible (`ECDSA_SECP256K1` or `ECDSA_HASH160`).
/// - A disabled key is a warning.
///
/// Key purpose is not checked: DIP-15 constrains these keys by type only, and
/// ECDH is defined over the secp256k1 keypair whatever its purpose. Purpose
/// policy belongs to the requests we *mint*
/// (`dash_sdk::platform::dashpay::recipient_key_purpose_is_valid` and the
/// own-key selector), where key separation can still be practiced.
pub fn validate_contact_request(
    sender_identity: &Identity,
    sender_key_index: u32,
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = validate_sender_key(sender_identity, sender_key_index);
    validation.merge(validate_recipient_key(
        recipient_identity,
        recipient_key_index,
    ));
    validation
}

pub(crate) fn validate_sender_key(
    sender_identity: &Identity,
    sender_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();

    match sender_identity.get_public_key_by_id(sender_key_index) {
        Some(key) => {
            if key.key_type() != KeyType::ECDSA_SECP256K1 {
                validation.add_error(format!(
                    "{} key {} has type {:?}, but ECDSA_SECP256K1 is required for ECDH",
                    ContactRequestKeySide::Sender,
                    sender_key_index,
                    key.key_type(),
                ));
            }

            // Disabled since the request was sent: still usable (DIP-11).
            if let Some(disabled_at) = key.disabled_at() {
                validation.add_warning(format!(
                    "{} key {} is disabled (at timestamp {}); accepted, as the request \
                     named it before",
                    ContactRequestKeySide::Sender,
                    sender_key_index,
                    disabled_at,
                ));
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "{} key index {} not found on identity {}",
                ContactRequestKeySide::Sender,
                sender_key_index,
                sender_identity.id(),
            ));
        }
    }

    validation
}

pub(crate) fn validate_recipient_key(
    recipient_identity: &Identity,
    recipient_key_index: u32,
) -> ContactRequestValidation {
    let mut validation = ContactRequestValidation::new();

    match recipient_identity.get_public_key_by_id(recipient_key_index) {
        Some(key) => {
            match key.key_type() {
                KeyType::ECDSA_SECP256K1 => {
                    // Ideal type for contact requests.
                }
                KeyType::ECDSA_HASH160 => {
                    validation.add_warning(format!(
                        "{} key {} is ECDSA_HASH160; full public key is needed for ECDH — \
                         ensure the full key is available",
                        ContactRequestKeySide::Recipient,
                        recipient_key_index,
                    ));
                }
                other => {
                    validation.add_error(format!(
                        "{} key {} has type {:?}, which is not compatible with ECDH",
                        ContactRequestKeySide::Recipient,
                        recipient_key_index,
                        other,
                    ));
                }
            }

            // Disabled since the request was sent: we still derive its
            // scalar, so the request stays usable (DIP-11).
            if let Some(disabled_at) = key.disabled_at() {
                validation.add_warning(format!(
                    "{} key {} is disabled (at timestamp {}); accepted, as the request \
                     named it before",
                    ContactRequestKeySide::Recipient,
                    recipient_key_index,
                    disabled_at,
                ));
            }
        }
        None => {
            validation.add_absent_key_error(format!(
                "{} key index {} not found on identity {}",
                ContactRequestKeySide::Recipient,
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
        let sk = SecretKey::from_bytes(&scalar).expect("in-range scalar");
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
            assert!(pubkey_decision, "the correct key must bind");
        }
    }
}
